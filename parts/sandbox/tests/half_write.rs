//! A write of another that is held halfway inside the kernel, with `userfaultfd`. That takes root, so
//! `make test-rust-root` runs it.

#![cfg(target_os = "linux")]
#![expect(unsafe_code, reason = "no safe call holds a write halfway")]
#![expect(
    clippy::unwrap_used,
    reason = "the held write is set up outside the test"
)]

use std::fs::{self, File};
use std::io::Read as _;
use std::os::fd::{AsRawFd as _, FromRawFd as _};
use std::os::unix::fs::FileExt as _;
use std::ptr;
use std::slice;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use adam_sandbox::files::{Files, Refused, Root};
use adam_sdk::kinds::files::{Act, Done, From, Reason};
use sha2::{Digest as _, Sha256};

const SIZE: usize = 4 << 20;
const HALF: usize = SIZE / 2;

// The requests of `linux/userfaultfd.h`.
const UFFD_API: libc::Ioctl = 0xc018_aa3f_u32 as libc::Ioctl;
const UFFD_REGISTER: libc::Ioctl = 0xc020_aa00_u32 as libc::Ioctl;
const UFFD_COPY: libc::Ioctl = 0xc028_aa03_u32 as libc::Ioctl;

/// Does one request, whose argument is the words of its struct.
fn request<const N: usize>(uffd: &File, request: libc::Ioctl, mut words: [u64; N]) {
    // SAFETY: each request is given the struct it names, which lives through the call.
    let done = unsafe { libc::ioctl(uffd.as_raw_fd(), request, words.as_mut_ptr()) };
    assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
}

/// Starts one write of `b`s over the whole file and holds it when half of it is copied: the second
/// half of its buffer is not there until the returned call puts it there.
fn half_write(file: File) -> impl FnOnce() {
    // SAFETY: a call with no pointer.
    let uffd = unsafe { libc::syscall(libc::SYS_userfaultfd, libc::O_CLOEXEC) };
    assert!(uffd >= 0, "{}", std::io::Error::last_os_error());
    // SAFETY: the descriptor is new and nobody else has it.
    let mut uffd = unsafe { File::from_raw_fd(i32::try_from(uffd).unwrap()) };
    request(&uffd, UFFD_API, [0xaa, 0, 0]);
    // SAFETY: a new mapping of its own, which is never unmapped while the test lives.
    let buffer = unsafe {
        let protection = libc::PROT_READ | libc::PROT_WRITE;
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let buffer = libc::mmap(ptr::null_mut(), SIZE, protection, flags, -1, 0);
        assert_ne!(buffer, libc::MAP_FAILED);
        assert_eq!(libc::madvise(buffer, SIZE, libc::MADV_NOHUGEPAGE), 0);
        buffer.cast::<u8>()
    };
    // SAFETY: the first half of the mapping, which is not watched.
    unsafe { buffer.write_bytes(b'b', HALF) };
    let second = buffer as u64 + HALF as u64;
    // Mode 1: tell of a page that is missing.
    request(&uffd, UFFD_REGISTER, [second, HALF as u64, 1, 0]);

    // SAFETY: the mapping lives as long as the process, and what is read of the second half is what
    // the kernel puts there before the read goes on.
    let all: &'static [u8] = unsafe { slice::from_raw_parts(buffer, SIZE) };
    let wrote = thread::spawn(move || file.write_all_at(all, 0));
    let mut fault = [0; 32];
    uffd.read_exact(&mut fault).unwrap();

    move || {
        let rest = vec![b'b'; HALF];
        request(
            &uffd,
            UFFD_COPY,
            [second, rest.as_ptr() as u64, HALF as u64, 0, 0],
        );
        wrote.join().unwrap().unwrap();
    }
}

fn digest(content: &[u8]) -> bytes::Bytes {
    Sha256::digest(content).to_vec().into()
}

#[test]
#[ignore = "takes root, for userfaultfd"]
fn nothing_is_changed_from_a_half_of_a_write() {
    let (old, whole) = (vec![b'a'; SIZE], vec![b'b'; SIZE]);
    let half = [&whole[..HALF], &old[HALF..]].concat();
    let write = Act::Write {
        path: "f".to_owned(),
        from: From::Digest(digest(&half)),
        to: digest(b"mine"),
        content: "mine".into(),
    };
    let remove = Act::Remove {
        path: "f".to_owned(),
        digest: digest(&half),
    };
    for change in [write, remove] {
        let top = tempfile::tempdir().unwrap();
        let folder = top.path().canonicalize().unwrap();
        let path = folder.join("f");
        fs::write(&path, &old).unwrap();
        let folder = folder.to_str().unwrap().to_owned();
        let root = Root {
            path: folder.clone(),
            writable: true,
        };
        let files = Files::new(folder, vec![root]);
        let key = "k".parse().unwrap();
        let finish = half_write(File::options().write(true).open(&path).unwrap());

        let read = Act::Read {
            path: "f".to_owned(),
            offset: 0,
            max_bytes: 0,
        };
        let Ok(Done::Read {
            content,
            digest: seen,
            ..
        }) = files.act(&key, &read)
        else {
            panic!("no read");
        };
        assert!(content == half, "the read sees the half");
        assert_eq!(seen, digest(&half));

        thread::scope(|scope| {
            let (done, ended) = mpsc::channel();
            let (files, key, change) = (&files, &key, &change);
            scope.spawn(move || done.send(files.act(key, change)));
            let early = ended.recv_timeout(Duration::from_millis(300));
            finish();
            assert!(early.is_err(), "the change did not wait for the write");
            let refused = ended.recv().unwrap();
            assert!(
                matches!(
                    &refused,
                    Err(Refused::Failed {
                        reason: Reason::OtherContent(_),
                        ..
                    })
                ),
                "{refused:?}"
            );
        });
        assert!(
            fs::read(&path).unwrap() == whole,
            "what the other wrote is there"
        );
    }
}
