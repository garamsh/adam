//! Question 3: a 1920x1080 BGRA frame from the input plugin to the brain, and crash behaviour.
use crate::common::*;
use crate::links::sock;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

pub const FRAME: usize = 1920 * 1080 * 4;
const SLOTS: usize = 3; // latest + being written + one per reader

/// Shared control page. The frames can then be mapped read-only by the reader.
#[repr(C)]
struct Ctl {
    latest: AtomicU64, // seq << 8 | slot; 0 = none
    held: AtomicU32,   // slot + 1 of this reader, 0 = none (one word per reader)
    refs: [AtomicU32; SLOTS], // the anonymous-refcount alternative
    done: AtomicU32,
    t_kill: AtomicU64,
    t0: [AtomicU64; SLOTS],
}
fn ctl(fd: RawFd) -> &'static Ctl { unsafe { &*(map(fd, 4096, true) as *const Ctl) } }
fn words(p: *mut u8) -> &'static mut [u64] { unsafe { std::slice::from_raw_parts_mut(p as *mut u64, FRAME / 8) } }
/// Reads every pixel; false when the frame mixes two writes.
fn intact(w: &[u64], seq: u64) -> bool { w.iter().fold(0, |a, &x| a | (x ^ seq)) == 0 }

impl Ctl {
    /// Hazard-pointer style: announce, then check that the announced slot is still the latest.
    fn acquire(&self, refcount: bool) -> Option<(u64, usize)> {
        loop {
            let l = self.latest.load(SeqCst);
            if l == 0 { return None; }
            let s = (l & 255) as usize;
            if refcount { self.refs[s].fetch_add(1, SeqCst); } else { self.held.store(s as u32 + 1, SeqCst); }
            if self.latest.load(SeqCst) == l { return Some((l >> 8, s)); }
            if refcount { self.refs[s].fetch_sub(1, SeqCst); }
        }
    }
    fn free_slot(&self, hold: bool) -> Option<usize> {
        let l = self.latest.load(SeqCst);
        let latest = if l == 0 { usize::MAX } else { (l & 255) as usize };
        if !hold { return Some(if l == 0 { 0 } else { (latest + 1) % 2 }); }
        let h = self.held.load(SeqCst) as usize;
        (0..SLOTS).find(|&s| s != latest && s + 1 != h && self.refs[s].load(SeqCst) == 0)
    }
}

fn send_fd(s: &UnixStream, data: &[u8], fd: RawFd) -> bool {
    unsafe {
        let mut iov = libc::iovec { iov_base: data.as_ptr() as *mut _, iov_len: data.len() };
        let mut c = [0u64; 4];
        let mut m: libc::msghdr = std::mem::zeroed();
        (m.msg_iov, m.msg_iovlen, m.msg_control, m.msg_controllen) = (&mut iov, 1, c.as_mut_ptr() as *mut _, libc::CMSG_SPACE(4) as _);
        let h = libc::CMSG_FIRSTHDR(&m);
        ((*h).cmsg_level, (*h).cmsg_type, (*h).cmsg_len) = (libc::SOL_SOCKET, libc::SCM_RIGHTS, libc::CMSG_LEN(4) as _);
        (libc::CMSG_DATA(h) as *mut i32).write_unaligned(fd);
        libc::sendmsg(s.as_raw_fd(), &m, libc::MSG_NOSIGNAL) == data.len() as isize
    }
}
fn recv_fd(s: &UnixStream, data: &mut [u8], flags: i32) -> Option<RawFd> {
    unsafe {
        let mut iov = libc::iovec { iov_base: data.as_mut_ptr() as *mut _, iov_len: data.len() };
        let mut c = [0u64; 4];
        let mut m: libc::msghdr = std::mem::zeroed();
        (m.msg_iov, m.msg_iovlen, m.msg_control, m.msg_controllen) = (&mut iov, 1, c.as_mut_ptr() as *mut _, 32);
        if libc::recvmsg(s.as_raw_fd(), &mut m, flags) != data.len() as isize { return None; }
        Some((libc::CMSG_DATA(libc::CMSG_FIRSTHDR(&m)) as *const i32).read_unaligned())
    }
}

/// A dma-buf over one slot of the pool, through /dev/udmabuf.
fn udmabuf(mem: RawFd, off: usize) -> RawFd {
    #[repr(C)]
    struct C { memfd: u32, flags: u32, offset: u64, size: u64 }
    let d = std::fs::OpenOptions::new().read(true).write(true).open("/dev/udmabuf").unwrap();
    let c = C { memfd: mem as u32, flags: 0, offset: off as u64, size: FRAME as u64 };
    let fd = unsafe { libc::ioctl(d.as_raw_fd(), 0x4018_7542, &c) };
    assert!(fd >= 0, "udmabuf: {}", std::io::Error::last_os_error());
    fd
}
fn dma_sync(fd: RawFd, end: bool) {
    let f: u64 = 1 | if end { 4 } else { 0 };
    assert_eq!(unsafe { libc::ioctl(fd, 0x4008_6200, &f) }, 0);
}
fn ring_bell(e: RawFd) {
    let v = 1u64;
    unsafe { libc::write(e, &v as *const _ as *const _, 8) };
}
fn wait_bell(e: RawFd) {
    let mut v = 0u64;
    unsafe { libc::read(e, &mut v as *mut _ as *mut _, 8) };
}

/// Modes: copy (pixels through the socket), shm-copy (into a slot, then the reference),
/// shm-ref (drawn in the slot, only the reference), shm-ref-sock (same, reference by socket),
/// dmabuf (shm-ref read through a dma-buf), perframe (a new memfd each frame), nohold (broken on
/// purpose: ignores the reader's hold, so the torn check must fire when the reader is slow).
pub fn writer(mode: &str, fps: u64, n: u64, s: RawFd, c: RawFd, bell: RawFd) {
    let (mut s, c) = (sock(s), ctl(c));
    let pooled = !matches!(mode, "copy" | "perframe");
    let mem = if pooled { memfd(FRAME * SLOTS) } else { -1 };
    let pool = if pooled { map(mem, FRAME * SLOTS, true) } else { std::ptr::null_mut() };
    if pooled {
        // After this seal nobody can map the pool writable again, so a reader cannot draw in it.
        // /dev/udmabuf refuses a pool that has it (EINVAL), so the dma-buf way goes without.
        if mode != "dmabuf" || std::env::var("FP_SEAL").is_ok() {
            assert_eq!(unsafe { libc::fcntl(mem, libc::F_ADD_SEALS, 0x10 /* F_SEAL_FUTURE_WRITE */) }, 0);
        }
        if mode == "dmabuf" {
            for i in 0..SLOTS { assert!(send_fd(&s, &[0], udmabuf(mem, i * FRAME))); }
        } else {
            assert!(send_fd(&s, &[0], mem));
        }
    }
    if matches!(mode, "shm-ref-sock" | "perframe") { s.set_nonblocking(true).unwrap(); }
    let mut src = vec![0u64; FRAME / 8];
    let (mut cost, mut stall) = (Vec::new(), 0);
    let start = now() + 200_000_000;
    for i in 1..=n {
        sleep_until(start + i * 1_000_000_000 / fps);
        let slot = if pooled { c.free_slot(mode != "nohold") } else { Some(0) };
        let Some(k) = slot else { stall += 1; continue };
        let dst = unsafe { pool.add(k * FRAME) };
        // Drawing is not part of the transport: it ends before t0.
        if matches!(mode, "copy" | "shm-copy" | "perframe") { src.fill(i); } else { words(dst).fill(i); }
        let t0 = now();
        let mut head = [0u8; 16];
        head[..8].copy_from_slice(&i.to_le_bytes());
        head[8..].copy_from_slice(&t0.to_le_bytes());
        let bytes = unsafe { std::slice::from_raw_parts(src.as_ptr() as *const u8, FRAME) };
        match mode {
            "copy" => { s.write_all(&head).unwrap(); s.write_all(bytes).unwrap(); }
            "perframe" => {
                let m = memfd(FRAME);
                let p = map(m, FRAME, true);
                unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, FRAME); libc::munmap(p as *mut _, FRAME) };
                stall += !send_fd(&s, &head, m) as u64;
                close(m);
            }
            _ => {
                if mode == "shm-copy" { unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, FRAME) }; }
                c.t0[k].store(t0, SeqCst);
                c.latest.store(i << 8 | k as u64, SeqCst);
                if mode == "shm-ref-sock" { let _ = s.write(&head); } else { ring_bell(bell); }
            }
        }
        if i > fps { cost.push((now() - t0) as i64); } // the first second is warm-up
    }
    c.done.store(1, SeqCst);
    ring_bell(bell);
    if mode == "copy" { let _ = s.write_all(&[0; 16]); }
    println!("{}", serde_json::json!({"publish": stats(&mut cost), "no_slot": stall}));
}

pub fn reader(mode: &str, fps: u64, n: u64, slow_ms: u64, s: RawFd, c: RawFd, bell: RawFd) {
    let (mut s, c) = (sock(s), ctl(c));
    let (mut dma, mut slots) = (vec![], vec![]);
    if mode == "dmabuf" {
        for _ in 0..SLOTS {
            let fd = recv_fd(&s, &mut [0], 0).unwrap();
            dma.push(fd);
            slots.push(map(fd, FRAME, false));
        }
    } else if !matches!(mode, "copy" | "perframe") {
        let p = map(recv_fd(&s, &mut [0], 0).unwrap(), FRAME * SLOTS, false);
        slots = (0..SLOTS).map(|i| unsafe { p.add(i * FRAME) }).collect();
    }
    let mut own = vec![0u64; FRAME / 8];
    let (mut got, mut read, mut torn, mut last, mut skipped) = (Vec::new(), Vec::new(), 0u64, 0u64, 0u64);
    let mut junk = vec![0u8; 65536];
    if mode == "perframe" { s.set_read_timeout(Some(std::time::Duration::from_millis(300))).unwrap(); }
    let pause = || std::thread::sleep(std::time::Duration::from_millis(slow_ms));
    loop {
        let (seq, t0, t1, ok);
        let mut head = [0u8; 16];
        let parse = |h: &[u8; 16]| (u64::from_le_bytes(h[..8].try_into().unwrap()), u64::from_le_bytes(h[8..].try_into().unwrap()));
        let t2;
        match mode {
            "copy" => {
                s.read_exact(&mut head).unwrap();
                (seq, t0) = parse(&head);
                if seq == 0 { break; }
                s.read_exact(unsafe { std::slice::from_raw_parts_mut(own.as_mut_ptr() as *mut u8, FRAME) }).unwrap();
                t1 = now();
                pause();
                t2 = now();
                ok = intact(&own, seq);
            }
            "perframe" => {
                let Some(mut fd) = recv_fd(&s, &mut head, 0) else {
                    if c.done.load(SeqCst) == 1 { break; }
                    continue;
                };
                while let Some(f) = recv_fd(&s, &mut head, libc::MSG_DONTWAIT) { close(fd); fd = f; }
                (seq, t0) = parse(&head);
                let p = map(fd, FRAME, false);
                t1 = now();
                pause();
                t2 = now();
                ok = intact(words(p), seq);
                unsafe { libc::munmap(p as *mut _, FRAME) };
                close(fd);
            }
            _ => {
                if mode == "shm-ref-sock" { if s.read(&mut junk).unwrap() == 0 { break; } } else { wait_bell(bell); }
                let Some((q, k)) = c.acquire(false) else { continue };
                if q == last {
                    c.held.store(0, SeqCst);
                    if c.done.load(SeqCst) == 1 { break; }
                    continue;
                }
                (seq, t0) = (q, c.t0[k].load(SeqCst));
                t1 = now();
                pause();
                t2 = now();
                if mode == "dmabuf" { dma_sync(dma[k], false); }
                ok = intact(words(slots[k]), seq);
                if mode == "dmabuf" { dma_sync(dma[k], true); }
                c.held.store(0, SeqCst);
            }
        }
        let t3 = now();
        // Not the last frame either: nothing newer follows it, so a slow reader would see it age.
        if seq > fps && seq < n {
            got.push(t1 as i64 - t0 as i64);
            read.push((t3 - t2) as i64);
            torn += !ok as u64;
            skipped += seq - last - 1;
        }
        last = seq;
        if seq == n { break; }
    }
    println!("{}", serde_json::json!({"arrive": stats(&mut got), "read": stats(&mut read), "torn": torn, "skipped": skipped, "last_seen": last}));
}

pub fn launch(mode: &str, fps: u64, secs: u64, slow_ms: u64, load: bool) -> serde_json::Value {
    let mut out = serde_json::json!({"bench": "frame", "kind": mode, "fps": fps, "slow_ms": slow_ms});
    let ((a, b), c, e) = (socketpair(), memfd(4096), eventfd());
    let n = fps * (secs + 1);
    let m = Meter::start(load);
    let r = role(&args!["frame-reader", mode, fps, n, slow_ms, b, c, e]).spawn().unwrap();
    let w = role(&args!["frame-writer", mode, fps, n, a, c, e]).spawn().unwrap();
    [a, b, c, e].into_iter().for_each(close);
    finish(vec![w, r], &mut out);
    m.stop(&mut out);
    out
}

/// A reader that takes a slot and dies holding it.
pub fn crasher(refcount: bool, s: RawFd, c: RawFd) {
    let (_s, c) = (sock(s), ctl(c));
    while c.acquire(refcount).is_none() {}
    std::thread::sleep(std::time::Duration::from_millis(20));
    c.t_kill.store(now(), SeqCst);
    unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
}

/// Kill 20 readers that hold a slot while a writer publishes at 60 fps; then kill a writer.
pub fn crash(refcount: bool) -> serde_json::Value {
    let cfd = memfd(4096);
    let c = ctl(cfd);
    let (mut seq, mut stalls, mut found) = (0u64, 0u64, Vec::new());
    for _ in 0..20 {
        let (a, b) = socketpair();
        unsafe { libc::fcntl(a, libc::F_SETFD, libc::FD_CLOEXEC) };
        let mut kid = role(&args!["frame-crasher", refcount, b, cfd]).spawn().unwrap();
        close(b);
        let mut next = now();
        loop {
            // The owner sleeps in poll until the next frame is due or a reader's socket closes.
            let wait = next.saturating_sub(now()).div_ceil(1_000_000) as i32;
            let mut p = libc::pollfd { fd: a, events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut p, 1, wait) } > 0 {
                found.push((now() - c.t_kill.load(SeqCst)) as i64);
                c.held.store(0, SeqCst); // possible only because the hold names its reader
                break;
            }
            seq += 1;
            match c.free_slot(true) {
                Some(k) => c.latest.store(seq << 8 | k as u64, SeqCst),
                None => stalls += 1,
            }
            next += 1_000_000_000 / 60;
        }
        kid.wait().unwrap();
        close(a);
    }
    let lost = (0..SLOTS).filter(|&s| c.refs[s].load(SeqCst) > 0).count();

    // A writer dies: the reader's mapping and the last published frame must stay good.
    let ((a, b), wc, e) = (socketpair(), memfd(4096), eventfd());
    let mut w = role(&args!["frame-writer", "shm-ref", 60, 100000, a, wc, e]).spawn().unwrap();
    close(a);
    let (s, wctl) = (sock(b), ctl(wc));
    let mem = recv_fd(&s, &mut [0], 0).unwrap();
    let p = map(mem, FRAME * SLOTS, false);
    std::thread::sleep(std::time::Duration::from_millis(700));
    w.kill().unwrap();
    w.wait().unwrap();
    let (q, k) = wctl.acquire(false).unwrap();
    let good = intact(words(unsafe { p.add(k * FRAME) }), q);
    let rw = unsafe { libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_WRITE, libc::MAP_SHARED, mem, 0) };
    serde_json::json!({"bench": "crash", "kind": if refcount { "refcount" } else { "held-by-name" }, "crashes": 20,
        "detect": stats(&mut found), "slots_lost": lost, "frames": seq, "frames_without_slot": stalls,
        "frame_good_after_writer_kill": good, "reader_can_map_writable": rw != libc::MAP_FAILED})
}
