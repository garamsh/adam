//! A launcher that is none: it takes what the core tells it, and plays the part that it was to start.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::io::{IoSliceMut, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::os::unix::net::{UnixListener, UnixStream};
use std::thread;
use std::time::Duration;

use adam_contract::body::v1beta1::{Plugin, Spec};
use adam_contract::core::v1beta1::Program;
use adam_contract::launcher::v1beta2::{
    CoreToLauncher, LauncherToCore, Listing, PluginEnded, RunningPlugin, StartPlugin,
    core_to_launcher::Request, launcher_to_core::Message as Told,
};
use adam_core_linux::body;
use adam_core_linux::launcher::Launcher;
use adam_core_linux::parts;
use adam_core_linux::store::Keep;
use adam_core_linux::way::{Run, read_word, write_word};
use adam_link::word::Word as W;
use adam_link::{Addition, Hello, Word};
use prost::Message as _;
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};

/// The next request, and the descriptors that came with it.
fn next(core: &mut UnixStream) -> (u64, Request, Vec<UnixStream>) {
    let mut length = [0; 4];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut beside = RecvAncillaryBuffer::new(&mut space);
    let mut into = [IoSliceMut::new(&mut length)];
    let got = recvmsg(&*core, &mut into, &mut beside, RecvFlags::CMSG_CLOEXEC).unwrap();
    assert!(got.bytes > 0, "the core is gone");
    core.read_exact(&mut length[got.bytes..]).unwrap();
    let files = beside.drain().flat_map(|one| match one {
        RecvAncillaryMessage::ScmRights(files) => files.map(UnixStream::from).collect(),
        _ => Vec::new(),
    });
    let files = files.collect();
    let mut bytes = vec![0; u32::from_be_bytes(length) as usize];
    core.read_exact(&mut bytes).unwrap();
    let asked = CoreToLauncher::decode(bytes.as_slice()).unwrap();
    (asked.id, asked.request.unwrap(), files)
}

fn answer(core: &mut UnixStream, id: u64, told: Told) {
    let message = LauncherToCore {
        id,
        message: Some(told),
    };
    let bytes = message.encode_to_vec();
    let length = u32::try_from(bytes.len()).unwrap();
    core.write_all(&length.to_be_bytes()).unwrap();
    core.write_all(&bytes).unwrap();
}

/// Ends what it is told to end, and says so.
fn end(core: &mut UnixStream) -> String {
    let (id, Request::EndPlugin(asked), _) = next(core) else {
        panic!("not told to end");
    };
    let ended = PluginEnded {
        plugin: asked.plugin,
        instance: asked.instance.clone(),
        end: None,
    };
    answer(core, id, Told::PluginEnded(ended));
    asked.instance
}

fn started(core: &mut UnixStream) -> (StartPlugin, Vec<UnixStream>) {
    let (_, Request::StartPlugin(asked), files) = next(core) else {
        panic!("not told to start");
    };
    (asked, files)
}

/// Says hello on the ends it was given, and hears the core say it back.
fn speaks(files: &[UnixStream]) {
    let [sure, _urgent] = files else {
        panic!("{} descriptors", files.len());
    };
    let mut sure = sure.try_clone().unwrap();
    sure.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let hello = Hello {
        versions: vec![1],
        max_word: 65_536,
        lost_after_ms: 10_000,
        // A brain is remembered, and has to say that it can be.
        can: vec![Addition::Memory.into()],
        ..Hello::default()
    };
    let word = Word {
        word: Some(W::Hello(hello)),
    };
    write_word(&mut sure, &word).unwrap();
    let back = read_word(&mut sure, 1 << 20).unwrap();
    assert!(matches!(back.word, Some(W::Hello(_))), "{back:?}");
}

#[test]
fn parts_are_started_over_the_launcher_and_ended_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("launcher.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let launcher = thread::spawn(move || {
        let (mut core, _) = listener.accept().unwrap();
        core.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let (id, Request::List(_), _) = next(&mut core) else {
            panic!("not asked what runs");
        };
        let left = RunningPlugin {
            plugin: "llm".to_owned(),
            instance: "before".to_owned(),
        };
        let listing = Listing {
            plugins: vec![left],
        };
        answer(&mut core, id, Told::Listing(listing));
        assert_eq!(end(&mut core), "before");

        let (first, files) = started(&mut core);
        assert_eq!(
            (first.plugin.as_str(), first.key.as_str()),
            ("llm", "model")
        );
        let start = first.start.unwrap();
        assert_eq!(start.name, "llm");
        assert!(!start.internet_limited);
        speaks(&files);
        (core, first.instance)
    });

    let run = Run::open(folder.path(), body::kinds).unwrap();
    let remote = run.remote();
    let run = thread::spawn(move || run.run(|_| {}).unwrap());
    let connected = Launcher::connect(&socket, remote.clone()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let configured = remote.configured();
    let keeping = thread::spawn(move || runtime.block_on(parts::keep(configured, connected)));

    let mut spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![Plugin {
            name: "llm".to_owned(),
            key: "model".to_owned(),
            program: Some(Program::default()),
            ..Plugin::default()
        }],
        ..Spec::default()
    };
    let keep = Keep {
        max_bytes: 0,
        max_age_ms: 0,
    };
    remote.configure(spec.encode_to_vec(), 0, Vec::new(), keep);
    let (mut core, first) = launcher.join().unwrap();

    // Another thing to tell it: the part that runs is ended before it is started again.
    spec.internet_limited = true;
    remote.configure(spec.encode_to_vec(), 0, Vec::new(), keep);
    assert_eq!(end(&mut core), first);
    let (second, files) = started(&mut core);
    assert_ne!(second.instance, first);
    assert!(second.start.unwrap().internet_limited);
    speaks(&files);

    // The launcher goes, and with it the core.
    drop(core);
    run.join().unwrap();
    keeping.join().unwrap();
}
