//! A conversation from end to end: a host says a text over `body.sock`, a brain hears it and says one back with the
//! device that a part of the host gives, and the host reads it there. The brain and that part are played here.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[path = "../../decide/tests/body/package.rs"]
#[expect(dead_code, reason = "the kind of this test is its own")]
mod package;

use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{
    ConfigureRequest, ForgetRequest, GetStatusRequest, HaltRequest, HaltState, Host, Plugin,
    ReadEventsRequest, ResumeRequest, Said, SayRequest, Spec, event::Data,
    read_events_response::Message as Read,
};
use adam_contract::text::v1beta2::{Heard, Say};
use adam_core_decide::{ActionId, Erasure, InputWhat, Joined, Memory, Part, Record};
use adam_core_linux::body::{self, serve};
use adam_core_linux::store::{Forgetting, Keep, Room, Store};
use adam_core_linux::way::{Remote, Run, read_word, write_word};
use adam_link::word::Word as W;
use adam_link::{
    Act, Addition, Device, DeviceState, Ended, Erased, Guard, Hello, Limits, Message as _, Outcome,
    Package, Register, Report, Stopped, Unit, Use, Why, Word, report,
};
use tonic::Code;
use tonic::transport::Channel;

/// A kind that the core has never heard of, with an action that says a text.
const VOICE: &str = r#"
syntax = "proto3";
package never.seen.voice.v1;
import "adam/kind/v1beta2/kind.proto";
option (adam.kind.v1beta2.kind) = {name: "never.seen/voice/v1"};
message Say {
  option (adam.kind.v1beta2.action) = {number: 1 name: "say" lasting: LASTING_ALWAYS needs_no_guard: true};
  string text = 1 [(adam.kind.v1beta2.field) = {max_bytes: 60000}];
}
"#;

struct Core {
    remote: Remote,
    run: JoinHandle<()>,
    server: tokio::task::JoinHandle<()>,
}

impl Core {
    async fn start(folder: &Path) -> (Self, BodyServiceClient<Channel>) {
        let run = Run::open(folder, body::kinds).unwrap();
        let (remote, id) = (run.remote(), run.id());
        let run = thread::spawn(move || run.run(|_| {}).unwrap());
        let socket = folder.join("body.sock");
        let (at, to) = (socket.clone(), remote.clone());
        let server = tokio::spawn(async move { serve(&at, to, id).await.unwrap() });
        let address = format!("unix:{}", socket.display());
        let client = loop {
            if let Ok(client) = BodyServiceClient::connect(address.clone()).await {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let core = Self {
            remote,
            run,
            server,
        };
        (core, client)
    }

    async fn end(self) {
        self.server.abort();
        let _ = self.server.await;
        self.remote.end();
        self.run.join().unwrap();
    }

    /// The ordered way of a part, and the urgent one to keep open.
    fn part(&self, name: &str, remembers: bool) -> (UnixStream, UnixStream) {
        let part = Part {
            name: name.to_owned(),
            joined: Joined::All,
            lost_after_ms: 10_000,
            away_after_ms: 20_000,
            shares_memory: false,
            remembers,
            reach: adam_link::Reach::Unspecified,
            may_halt: false,
            asks_to_register: false,
            unguarded: Vec::new(),
            trusted: Vec::new(),
        };
        let (_, ways) = self.remote.sockets(part).unwrap();
        ways.sure
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        (ways.sure, ways.urgent)
    }
}

fn say(to: &mut UnixStream, word: W) {
    write_word(to, &Word { word: Some(word) }).unwrap();
}

/// The next word for which `wanted` gives something.
fn hear<T>(from: &mut UnixStream, mut wanted: impl FnMut(W) -> Option<T>) -> T {
    loop {
        let word = read_word(from, 1 << 20).unwrap().word.unwrap();
        assert!(!matches!(word, W::Bye(_)), "{word:?}");
        if let Some(found) = wanted(word) {
            return found;
        }
    }
}

fn hello(can: Vec<i32>, uses: Vec<Use>) -> W {
    W::Hello(Hello {
        versions: vec![1],
        max_word: 65_536,
        lost_after_ms: 10_000,
        can,
        uses,
        ..Hello::default()
    })
}

/// The part of the host: one device that takes what is said to the owner.
/// `mark`: the one that the core made for this thing, 0 at first. Returns the one that it has now.
fn registers(host: &mut UnixStream, can: &[Addition], mark: u64) -> u64 {
    // The kind is the part's own: the spec brings none.
    let can = can.iter().map(|&one| one.into()).collect();
    say(host, hello(can, Vec::new()));
    hear(host, |word| matches!(word, W::Hello(_)).then_some(()));
    let data = package::package(VOICE).unwrap();
    let voice = adam_core_decide::Kind::parse(&data).unwrap();
    let brought = Package {
        kind: Some(voice.version()),
        data,
        more: false,
    };
    say(host, W::Package(brought));
    let device = Device {
        number: 1,
        name: "voice".into(),
        kind: Some(voice.version()),
        limits: Some(Limits {
            safe_within_ms: 10,
            max_open: 4,
            max_arguments: 61000,
            dead_within_ms: 50,
            guard: Guard::DeviceTimeout.into(),
            ..Limits::default()
        }),
        state: DeviceState::Ready.into(),
        ..Device::default()
    };
    let register = Register {
        unit: Some(Unit {
            mark,
            ..Unit::default()
        }),
        devices: vec![device],
        more: false,
    };
    say(host, W::Register(register));
    hear(host, |word| match word {
        W::Registered(registered) => {
            assert!(registered.taken, "{}", registered.text);
            Some(registered.mark)
        }
        _ => None,
    })
}

/// The brain, once it has what the core has for it: where its actions begin, and the device to say with.
fn brain_is_ready(brain: &mut UnixStream) -> (u64, Device) {
    let uses = Use {
        kind: "never.seen/voice/v1".into(),
        holds: true,
        ..Use::default()
    };
    say(brain, hello(vec![Addition::Memory.into()], vec![uses]));
    let (mut origin, mut device) = (0, None);
    hear(brain, |word| {
        match word {
            W::Hello(hello) => origin = hello.origin,
            W::Register(register) => device = register.devices.into_iter().next().or(device.take()),
            W::Ready(_) => return Some(()),
            _ => {}
        }
        None
    });
    (origin, device.expect("the device of the host"))
}

async fn said(client: &mut BodyServiceClient<Channel>) -> Said {
    let request = ReadEventsRequest {
        after: 0,
        types: vec!["said".to_owned()],
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    let next = tokio::time::timeout(Duration::from_secs(20), events.message());
    match next.await.unwrap().unwrap().unwrap().message.unwrap() {
        Read::Event(event) => match event.data.unwrap() {
            Data::Said(said) => said,
            other => panic!("{other:?}"),
        },
        Read::Expired(expired) => panic!("expired, goes on after {}", expired.after),
    }
}

/// A conversation up to where the part of the host has the brain's `say` and has not answered it.
struct Saying {
    core: Core,
    client: BodyServiceClient<Channel>,
    host: UnixStream,
    brain: UnixStream,
    act: Act,
    /// Of the part of the host.
    mark: u64,
    // Held open, so that no way is closed.
    _urgent: [UnixStream; 2],
}

async fn saying(folder: &Path) -> Saying {
    saying_with(folder, &[Addition::Kinds], "hi", "hello").await
}

async fn saying_with(folder: &Path, can: &[Addition], heard: &str, answered: &str) -> Saying {
    let (core, mut client) = Core::start(folder).await;
    let plugin = |name: &str, remembers| Plugin {
        name: name.to_owned(),
        remembers,
        ..Plugin::default()
    };
    let spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![plugin("desk", false), plugin("mind", true)],
        host: Some(Host {
            from: "desk".to_owned(),
            ..Host::default()
        }),
        ..Spec::default()
    };
    let configure = ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces: 0,
    };
    client.configure(configure).await.unwrap();

    let (mut host, host_urgent) = core.part("desk", false);
    let mark = registers(&mut host, can, 0);
    let (mut brain, brain_urgent) = core.part("mind", true);
    let (origin, device) = brain_is_ready(&mut brain);

    let heard = Heard {
        text: heard.to_owned(),
        ..Heard::default()
    };
    let request = SayRequest {
        key: "one".to_owned(),
        brain: String::new(),
        source: "person".to_owned(),
        heard: Some(heard),
    };
    client.say(request).await.unwrap();
    hear(&mut brain, |word| matches!(word, W::Input(_)).then_some(()));

    let answer = Say {
        text: answered.to_owned(),
        ..Say::default()
    };
    let act = Act {
        device: device.number,
        r#type: 1,
        key: Some(ActionId { origin, number: 1 }.into()),
        arguments: answer.encode_to_vec(),
        epoch: device.epoch,
        ..Act::default()
    };
    say(&mut brain, W::Act(act));
    let act = hear(&mut host, |word| match word {
        W::Act(act) => Some(act),
        _ => None,
    });
    Saying {
        core,
        client,
        host,
        brain,
        act,
        mark,
        _urgent: [host_urgent, brain_urgent],
    }
}

fn is_done(to: &mut UnixStream, act: &Act) {
    let done = Ended {
        outcome: Outcome::Done.into(),
        ..Ended::default()
    };
    let report = Report {
        key: act.key,
        retry: act.retry,
        what: Some(report::What::Ended(done)),
    };
    say(to, W::Report(report));
}

#[tokio::test]
async fn what_the_host_says_is_answered_to_it() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act,
        mark: _,
        _urgent,
    } = saying(folder.path()).await;
    is_done(&mut host, &act);
    let told = said(&mut client).await;
    assert_eq!(told.brain, "mind");
    assert_eq!(told.say.unwrap().text, "hello");
    core.end().await;

    // It is there after another start, under the same key.
    let (core, mut client) = Core::start(folder.path()).await;
    assert_eq!(said(&mut client).await.repeat_key, told.repeat_key);
    core.end().await;
}

#[tokio::test]
async fn the_status_names_an_action_while_it_is_open() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act,
        mark: _,
        _urgent,
    } = saying(folder.path()).await;
    let open = async |client: &mut BodyServiceClient<Channel>| {
        let response = client.get_status(GetStatusRequest {}).await.unwrap();
        response.into_inner().status.unwrap().open_actions
    };
    let before = open(&mut client).await;
    is_done(&mut host, &act);
    // The same key that the event of the action names.
    let key = said(&mut client).await.repeat_key;
    assert_eq!(before, [key]);
    assert_eq!(open(&mut client).await, Vec::<String>::new());
    core.end().await;
}

#[tokio::test]
async fn a_halt_says_who_why_and_what_is_not_confirmed_to_have_stopped() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        mut client,
        host: _host,
        brain: _brain,
        act,
        mark: _,
        _urgent: [mut host_urgent, _brain_urgent],
    } = saying(folder.path()).await;
    let halt = HaltRequest {
        reason: "the task has ended".to_owned(),
    };
    let number = client.halt(halt).await.unwrap().into_inner().number;
    let epoch = hear(&mut host_urgent, |word| match word {
        W::Stop(stop) => Some(stop.epoch),
        _ => None,
    });
    let stopped = Stopped {
        epoch,
        unsure: vec![act.key.unwrap()],
        ..Stopped::default()
    };
    say(&mut host_urgent, W::Stopped(stopped));
    let halt = loop {
        let halt = halt_of(&mut client).await;
        if !halt.unconfirmed.is_empty() {
            break halt;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(halt.halted);
    assert_eq!((halt.by.as_str(), halt.number), ("host", number));
    assert_eq!(halt.reason, "the task has ended");
    assert!(!halt.more_unconfirmed);
    let [unconfirmed] = &halt.unconfirmed[..] else {
        panic!("{halt:?}")
    };
    let key = act.key.unwrap();
    let key = format!("{:016x}-{}", key.origin, key.number);
    assert_eq!(unconfirmed.repeat_key, key);
    assert!(!unconfirmed.reason.is_empty());
    let told = first_halt(&mut client).await;
    assert_eq!(
        (told.halted, told.by.as_str(), told.number),
        (true, "host", number)
    );
    assert_eq!(told.reason, "the task has ended");
    core.end().await;

    // A core that starts again says the same, and its unit has not registered yet.
    let (core, mut client) = Core::start(folder.path()).await;
    let after = halt_of(&mut client).await;
    assert_eq!(
        (after.by, after.reason, after.number),
        (halt.by, halt.reason, number)
    );
    assert_eq!(after.unconfirmed[0].repeat_key, key);
    let resume = ResumeRequest { number };
    let resumed = client.resume(resume).await.unwrap().into_inner();
    let resumed = resumed.halt.unwrap();
    assert!(!resumed.halted);
    assert_eq!(resumed.reason, "the task has ended");
    assert_eq!(resumed.unconfirmed[0].repeat_key, key);
    core.end().await;
}

async fn halt_of(client: &mut BodyServiceClient<Channel>) -> HaltState {
    let response = client.get_status(GetStatusRequest {}).await.unwrap();
    response.into_inner().status.unwrap().halt.unwrap()
}

async fn first_halt(client: &mut BodyServiceClient<Channel>) -> HaltState {
    let request = ReadEventsRequest {
        after: 0,
        types: vec!["halt".to_owned()],
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    let next = tokio::time::timeout(Duration::from_secs(20), events.message());
    match next.await.unwrap().unwrap().unwrap().message.unwrap() {
        Read::Event(event) => match event.data.unwrap() {
            Data::Halt(halt) => halt,
            other => panic!("{other:?}"),
        },
        Read::Expired(expired) => panic!("expired, goes on after {}", expired.after),
    }
}

#[tokio::test]
async fn a_say_that_nobody_can_tell_of_is_told_when_it_turns_out_done() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        mut client,
        mut host,
        mut brain,
        act,
        mark: _,
        _urgent,
    } = saying(folder.path()).await;

    // A part that answers twice that it knows nothing of it leaves nobody who can tell.
    for _ in 0..2 {
        let nothing = Report {
            key: act.key,
            retry: act.retry,
            what: None,
        };
        say(&mut host, W::Report(nothing));
        thread::sleep(Duration::from_millis(500));
    }
    hear(&mut brain, |word| match word {
        W::Report(report) => matches!(
            &report.what,
            Some(report::What::Ended(ended)) if ended.outcome() == Outcome::Unspecified
        )
        .then_some(()),
        _ => None,
    });
    is_done(&mut host, &act);

    assert_eq!(said(&mut client).await.say.unwrap().text, "hello");
    core.end().await;
}

/// Set where the disk of the test below is the small one.
const SMALL: &str = "ADAM_CORE_LINUX_TEST_SMALL_DISK";

/// Takes all the room that is left.
fn fill(path: &Path) {
    let mut file = File::create(path).unwrap();
    let mut size = 1 << 20;
    while size > 0 {
        if file.write_all(&vec![1; size]).is_err() {
            size /= 2;
        }
    }
}

/// Not a test of its own: the run inside the small filesystem.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "run by what_waits_for_a_full_disk_stays_within_its_limit"]
async fn says_again_and_again_on_a_full_disk() {
    let folder = std::env::var_os(SMALL).expect("started by the test");
    let folder = Path::new(&folder);
    let Saying {
        core,
        mut client,
        mut host,
        mut brain,
        act,
        mark: _,
        _urgent,
    } = saying(&folder.join("body")).await;
    is_done(&mut host, &act);
    said(&mut client).await;
    fill(&folder.join("filler"));

    let origin = act.key.as_ref().unwrap().origin;
    let long = Say {
        text: "x".repeat(59_000),
        ..Say::default()
    };
    let again = Act {
        key: Some(ActionId { origin, number: 2 }.into()),
        device: act.device,
        r#type: 1,
        arguments: long.encode_to_vec(),
        epoch: act.epoch,
        ..Act::default()
    };
    for _ in 0..400 {
        say(&mut brain, W::Act(again.clone()));
        let why = hear(&mut brain, |word| match word {
            W::Report(Report {
                what: Some(report::What::NotStarted(refused)),
                ..
            }) => Some(refused.why()),
            _ => None,
        });
        // Each was refused for the disk alone, so each was sent and waits to be told.
        assert_eq!(why, Why::NoRoom);
    }
    std::fs::remove_file(folder.join("filler")).unwrap();
    // The next write takes what waits with it.
    let next = SayRequest {
        key: "two".to_owned(),
        source: "person".to_owned(),
        heard: Some(Heard {
            text: "hi".to_owned(),
            ..Heard::default()
        }),
        ..SayRequest::default()
    };
    client.say(next).await.unwrap();

    let request = ReadEventsRequest {
        after: 0,
        types: Vec::new(),
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    let mut long_ones = 0;
    while let Ok(next) = tokio::time::timeout(Duration::from_secs(3), events.message()).await {
        let message = next.unwrap().unwrap().message.unwrap();
        if let Read::Event(event) = message
            && let Some(Data::ActionSent(sent)) = event.data
            && sent.content.is_some_and(|c| c.arguments.len() > 50_000)
        {
            long_ones += 1;
        }
    }
    // All 400 would be told without a limit. What waits holds 4 MiB, 71 of them, and the store has room left
    // for some on the full disk.
    assert!((1..200).contains(&long_ones), "{long_ones}");
    core.end().await;
}

#[cfg(target_os = "linux")]
#[test]
fn what_waits_for_a_full_disk_stays_within_its_limit() {
    let folder = tempfile::tempdir().unwrap();
    let mount = "mount -t tmpfs -o size=32m tmpfs \"$1\" && exec \"$2\" --exact says_again_and_again_on_a_full_disk --ignored --nocapture";
    let status = Command::new("unshare")
        .args(["-Urm", "sh", "-c", mount, "sh"])
        .arg(folder.path())
        .arg(std::env::current_exe().unwrap())
        .env(SMALL, folder.path())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

#[tokio::test]
async fn a_part_that_the_spec_drops_is_told_as_gone() {
    let folder = tempfile::tempdir().unwrap();
    // The host has an action that is not over.
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act: _,
        mark: _,
        _urgent,
    } = saying(folder.path()).await;
    let mind = Plugin {
        name: "mind".to_owned(),
        remembers: true,
        ..Plugin::default()
    };
    let spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![mind],
        ..Spec::default()
    };
    let configure = ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces: 1,
    };
    client.configure(configure).await.unwrap();

    let request = ReadEventsRequest {
        after: 0,
        types: Vec::new(),
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    let (mut is_gone, mut is_ended) = (false, false);
    let told = async {
        while !(is_gone && is_ended) {
            let next = events.message().await.unwrap().unwrap().message.unwrap();
            let Read::Event(event) = next else {
                panic!("{next:?}");
            };
            match event.data {
                Some(Data::Unit(unit)) if unit.unit == "desk" => is_gone |= !unit.registered,
                Some(Data::ActionEnded(_)) => is_ended = true,
                _ => {}
            }
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(5), told).await;
    waited.unwrap_or_else(|_| panic!("gone: {is_gone}, ended: {is_ended}"));
    // Its end, and not a wait that ran out.
    io::copy(&mut host, &mut io::sink()).expect("the way to what was dropped is open");
    core.end().await;
}

#[tokio::test]
async fn a_brain_that_the_spec_drops_is_not_waited_for() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act,
        mark: _,
        _urgent,
    } = saying(folder.path()).await;
    let desk = Plugin {
        name: "desk".to_owned(),
        ..Plugin::default()
    };
    let spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![desk],
        ..Spec::default()
    };
    let configure = ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces: 1,
    };
    client.configure(configure).await.unwrap();

    // What it left running is stopped, and done with.
    hear(&mut host, |word| matches!(word, W::Stop(_)).then_some(()));
    is_done(&mut host, &act);
    let idle = async {
        loop {
            let status = client.get_status(GetStatusRequest::default()).await;
            if status.unwrap().into_inner().status.unwrap().idle {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(5), idle).await;
    waited.expect("the body waits for a brain that is no part of it");
    core.end().await;
}

#[tokio::test]
async fn a_core_that_ended_right_after_a_spec_takes_out_what_it_drops() {
    let folder = tempfile::tempdir().unwrap();
    let Saying { core, .. } = saying(folder.path()).await;
    core.end().await;
    // The spec is on the disk and nothing that follows from it is.
    let (mut store, _) = Store::open(folder.path(), Room::default()).unwrap();
    let spec = Spec {
        name: "demo".to_owned(),
        ..Spec::default()
    };
    store
        .set_spec(2, &spec.encode_to_vec(), Keep::default())
        .unwrap();
    drop(store);

    let (core, mut client) = Core::start(folder.path()).await;
    let request = ReadEventsRequest {
        after: 0,
        types: Vec::new(),
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    let (mut gone, mut why) = (None, None);
    let told = async {
        while gone.is_none() || why.is_none() {
            let next = events.message().await.unwrap().unwrap().message.unwrap();
            let Read::Event(event) = next else {
                panic!("{next:?}");
            };
            match event.data {
                Some(Data::Unit(unit)) if !unit.registered => gone = Some(unit.unit),
                Some(Data::ActionEnded(ended)) => why = ended.end.map(|end| end.message),
                _ => {}
            }
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(5), told).await;
    waited.unwrap_or_else(|_| panic!("no end of both"));
    assert_eq!(gone.as_deref(), Some("desk"));
    assert_eq!(why.as_deref(), Some("the device was taken out"));
    core.end().await;
}

#[tokio::test]
async fn a_way_that_comes_after_the_spec_dropped_its_part_is_closed() {
    let folder = tempfile::tempdir().unwrap();
    let (core, mut client) = Core::start(folder.path()).await;
    let spec = Spec {
        name: "demo".to_owned(),
        ..Spec::default()
    };
    let configure = ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces: 0,
    };
    client.configure(configure).await.unwrap();

    // It was asked for before the spec.
    let (mut way, _urgent) = core.part("mind", true);
    // Its end, and not a wait that ran out.
    assert_eq!(way.read(&mut [0]).unwrap(), 0);
    core.end().await;
}

#[tokio::test]
async fn the_status_lists_each_plugin_and_each_unit() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        mut client,
        host,
        brain: _brain,
        act: _,
        mark: _,
        _urgent,
    } = saying(folder.path()).await;
    let status = client.get_status(GetStatusRequest::default()).await;
    let status = status.unwrap().into_inner().status.unwrap();
    let plugins: Vec<_> = (status.plugins.iter())
        .map(|one| (one.plugin.as_str(), one.running, one.starts))
        .collect();
    assert_eq!(plugins, [("desk", true, 1), ("mind", true, 1)]);
    let [unit] = status.units.as_slice() else {
        panic!("{:?}", status.units);
    };
    assert_eq!((unit.unit.as_str(), unit.registered), ("desk", true));
    let [device] = unit.devices.as_slice() else {
        panic!("{:?}", unit.devices);
    };
    assert_eq!(
        (device.name.as_str(), device.unit.as_str(), device.reachable),
        ("desk.voice", "desk", true)
    );
    assert_ne!(device.number, 0);
    let kind = device.kind.as_ref().unwrap();
    assert_eq!(
        (kind.name.as_str(), kind.digest.len()),
        ("never.seen/voice/v1", 32)
    );
    assert_eq!(device.limits.as_ref().unwrap().max_open_actions, 4);

    // The part goes, and its unit stays: nobody has forgotten it.
    host.shutdown(std::net::Shutdown::Both).unwrap();
    let gone = async {
        loop {
            let status = client.get_status(GetStatusRequest::default()).await;
            let status = status.unwrap().into_inner().status.unwrap();
            if !status.plugins[0].running {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let status = tokio::time::timeout(Duration::from_secs(5), gone).await;
    let status = status.expect("it is said to run");
    assert!(!status.units[0].devices[0].reachable);
    core.end().await;
}

const HEARD: &str = "the-words-of-a-person-to-forget";
const ANSWERED: &str = "the-words-of-a-brain-to-forget";

fn forget(key: &str, brain: &str) -> ForgetRequest {
    ForgetRequest {
        key: key.to_owned(),
        brain: brain.to_owned(),
    }
}

/// The types of all events that are kept, in their order.
async fn types(client: &mut BodyServiceClient<Channel>, count: usize) -> Vec<String> {
    let request = ReadEventsRequest {
        after: 0,
        types: Vec::new(),
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    let mut types = Vec::new();
    while types.len() < count {
        let next = tokio::time::timeout(Duration::from_secs(20), events.message());
        match next.await.unwrap().unwrap().unwrap().message.unwrap() {
            Read::Event(event) => types.push(event.r#type),
            Read::Expired(expired) => panic!("expired, goes on after {}", expired.after),
        }
    }
    types
}

/// The files in `folder` that hold `text`.
fn holding(folder: &Path, text: &str) -> Vec<String> {
    let files = std::fs::read_dir(folder).unwrap().map(|file| file.unwrap());
    let files = files.filter(|file| file.file_type().unwrap().is_file());
    let holds = files.filter(|file| {
        let bytes = std::fs::read(file.path()).unwrap();
        bytes.windows(text.len()).any(|at| at == text.as_bytes())
    });
    holds
        .map(|file| file.file_name().into_string().unwrap())
        .collect()
}

#[tokio::test]
async fn a_forgotten_conversation_is_gone_from_the_disk_and_stays_gone() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act,
        mark: _,
        _urgent,
    } = saying_with(folder.path(), &[Addition::Kinds], HEARD, ANSWERED).await;
    is_done(&mut host, &act);
    said(&mut client).await;
    assert_ne!(holding(folder.path(), HEARD), Vec::<String>::new());
    assert_ne!(holding(folder.path(), ANSWERED), Vec::<String>::new());

    let left = client
        .forget(forget("once", ""))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(left.units_left, Vec::<String>::new());
    assert_eq!(holding(folder.path(), HEARD), Vec::<String>::new());
    assert_eq!(holding(folder.path(), ANSWERED), Vec::<String>::new());
    // The spec and the unit stay as they were told; what was said and done is emptied in its place.
    let kept = [
        "spec",
        "unit",
        "erased",
        "erased",
        "erased",
        "erased",
        "forgotten",
    ];
    assert_eq!(types(&mut client, kept.len()).await, kept);
    core.end().await;

    let (core, mut client) = Core::start(folder.path()).await;
    assert_eq!(types(&mut client, kept.len()).await, kept);
    // The brain begins anew, and hears nothing of before.
    let (mut brain, _brain_urgent) = core.part("mind", true);
    let (origin, _) = brain_is_ready(&mut brain);
    assert_ne!(origin, ActionId::from(act.key.unwrap()).origin);
    // The key of what was said still stands for it, with whatever content, and nothing is said.
    let again = SayRequest {
        key: "one".to_owned(),
        brain: String::new(),
        source: "person".to_owned(),
        heard: Some(Heard {
            text: "other words".to_owned(),
            ..Heard::default()
        }),
    };
    assert_eq!(client.say(again).await.unwrap().into_inner().input, 1);
    let later = SayRequest {
        key: "two".to_owned(),
        brain: String::new(),
        source: "person".to_owned(),
        heard: Some(Heard {
            text: "after".to_owned(),
            ..Heard::default()
        }),
    };
    assert_eq!(client.say(later).await.unwrap().into_inner().input, 2);
    // The same call deletes nothing that came after it, and its key names no other brain.
    client.forget(forget("once", "")).await.unwrap();
    assert_ne!(holding(folder.path(), "after"), Vec::<String>::new());
    let other = client.forget(forget("once", "mind")).await.unwrap_err();
    assert_eq!(other.code(), Code::InvalidArgument);
    let unknown = client.forget(forget("twice", "nobody")).await.unwrap_err();
    assert_eq!(unknown.code(), Code::NotFound);
    core.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_unit_that_has_not_deleted_what_it_kept_is_named_until_it_has() {
    let folder = tempfile::tempdir().unwrap();
    let erasing = [Addition::Kinds, Addition::Erase];
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act,
        mark,
        _urgent,
    } = saying_with(folder.path(), &erasing, HEARD, ANSWERED).await;
    is_done(&mut host, &act);
    said(&mut client).await;

    // The unit is reached and is silent, then it goes: it is told to nobody that can answer.
    let mut asking = client.clone();
    let call = tokio::spawn(async move { asking.forget(forget("once", "mind")).await });
    let origin = ActionId::from(act.key.unwrap()).origin;
    let told = hear(&mut host, |word| match word {
        W::Erase(erase) => Some(erase),
        _ => None,
    });
    assert_eq!(told.origin, origin);
    assert!(!call.is_finished());
    host.shutdown(std::net::Shutdown::Both).unwrap();
    let left = call.await.unwrap().unwrap().into_inner();
    assert_eq!(left.units_left, ["desk"]);
    core.end().await;

    // It is told after another start too, and the same call says when it has.
    let (core, mut client) = Core::start(folder.path()).await;
    let (mut host, _host_urgent) = core.part("desk", false);
    // It is the thing that it was, and so it still keeps what it kept.
    registers(&mut host, &erasing, mark);
    let told = hear(&mut host, |word| match word {
        W::Erase(erase) => Some(erase),
        _ => None,
    });
    assert_eq!(told.origin, origin);
    let erased = Erased {
        unit: told.unit,
        origin,
    };
    say(&mut host, W::Erased(erased));
    let left = client.forget(forget("once", "mind")).await.unwrap();
    assert_eq!(left.into_inner().units_left, Vec::<String>::new());
    core.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_action_of_a_forgotten_conversation_comes_to_is_not_said() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act,
        mark: _,
        _urgent,
    } = saying_with(folder.path(), &[Addition::Kinds], HEARD, ANSWERED).await;
    let mut asking = client.clone();
    let call = tokio::spawn(async move { asking.forget(forget("once", "")).await });
    // The action that runs is stopped, and ends done all the same.
    hear(&mut host, |word| matches!(word, W::Stop(_)).then_some(()));
    is_done(&mut host, &act);
    call.await.unwrap().unwrap();
    let kept = ["spec", "unit", "erased", "erased", "forgotten"];
    assert_eq!(types(&mut client, kept.len()).await, kept);
    let status = client.get_status(GetStatusRequest::default()).await;
    let status = status.unwrap().into_inner().status.unwrap();
    assert_eq!(status.last_event, 5);
    assert_eq!(holding(folder.path(), ANSWERED), Vec::<String>::new());
    core.end().await;
}

#[tokio::test]
async fn a_core_that_ended_before_the_disk_was_rid_of_it_does_the_rest_at_its_start() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        client: _,
        mut host,
        brain: _brain,
        act,
        mark: _,
        _urgent,
    } = saying_with(folder.path(), &[Addition::Kinds], HEARD, ANSWERED).await;
    is_done(&mut host, &act);
    core.end().await;

    // As far as a core gets that ends right after the write that takes the conversation out of use.
    let (mut store, records) = Store::open(folder.path(), Room::default()).unwrap();
    let memory = records.into_iter().find_map(|record| match record {
        Record::Memory(memory) => Some(memory),
        _ => None,
    });
    let memory = memory.expect("the memory of the brain");
    let erasure = Erasure {
        part: "mind".to_owned(),
        origin: memory.origin,
        units: Vec::new(),
    };
    store.expect_forget(Forgetting {
        key: "once".to_owned(),
        asked: String::new(),
        brain: "mind".to_owned(),
        origin: memory.origin,
        last_input: memory.last_input,
    });
    let anew = Memory {
        origin: memory.origin + 1,
        keys: Vec::new(),
        units: Vec::new(),
        ..memory
    };
    let forgot = Record::Forget {
        memory: anew,
        erasure,
    };
    store.write(&forgot).unwrap();
    drop(store);
    assert_ne!(holding(folder.path(), ANSWERED), Vec::<String>::new());

    let (core, mut client) = Core::start(folder.path()).await;
    assert_eq!(holding(folder.path(), HEARD), Vec::<String>::new());
    assert_eq!(holding(folder.path(), ANSWERED), Vec::<String>::new());
    let left = client.forget(forget("once", "")).await.unwrap();
    assert_eq!(left.into_inner().units_left, Vec::<String>::new());
    core.end().await;
}

#[tokio::test]
async fn a_large_conversation_goes_from_the_disk_a_part_at_a_time() {
    let folder = tempfile::tempdir().unwrap();
    let Saying {
        core,
        client: _,
        host: _host,
        brain: _brain,
        act: _,
        mark: _,
        _urgent,
    } = saying_with(folder.path(), &[Addition::Kinds], HEARD, ANSWERED).await;
    core.end().await;

    let (mut store, records) = Store::open(folder.path(), Room::default()).unwrap();
    let memory = records.into_iter().find_map(|record| match record {
        Record::Memory(memory) => Some(memory),
        _ => None,
    });
    let memory = memory.expect("the memory of the brain");
    let heard = Heard {
        text: HEARD.repeat((3 << 20) / HEARD.len()),
        ..Heard::default()
    };
    let last_input = memory.last_input + 3;
    for number in memory.last_input + 1..=last_input {
        let said = adam_core_decide::Input {
            part: "mind".to_owned(),
            number,
            key: format!("large-{number}"),
            at_unix_ns: 1,
            source: "person".to_owned(),
            trusted: true,
            what: InputWhat::Said(heard.encode_to_vec().into()),
        };
        store.write(&Record::Input(said)).unwrap();
    }
    store.expect_forget(Forgetting {
        key: "once".to_owned(),
        asked: String::new(),
        brain: "mind".to_owned(),
        origin: memory.origin,
        last_input,
    });
    let forgot = Record::Forget {
        memory: Memory {
            origin: memory.origin + 1,
            last_input,
            keys: Vec::new(),
            units: Vec::new(),
            ..memory.clone()
        },
        erasure: Erasure {
            part: "mind".to_owned(),
            origin: memory.origin,
            units: Vec::new(),
        },
    };
    store.write(&forgot).unwrap();

    // Other work has its turn before all of it is gone.
    assert!(!store.wipe_some().unwrap());
    assert_ne!(holding(folder.path(), HEARD), Vec::<String>::new());
    // The rest goes on from there.
    store.wipe().unwrap();
    drop(store);
    assert_eq!(holding(folder.path(), HEARD), Vec::<String>::new());
    assert_eq!(holding(folder.path(), ANSWERED), Vec::<String>::new());
}

/// What the command of the tests below came to, which is looked for on the disk.
const CAME_TO: &str = "what-the-action-came-to";

/// Not a test of its own: the run inside the small filesystem.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by a_forgetting_that_a_full_disk_refused_is_not_begun_a_second_time"]
async fn forgets_again_and_again_on_a_full_disk() {
    let folder = std::env::var_os(SMALL).expect("started by the test");
    let folder = Path::new(&folder);
    let body = folder.join("body");
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act,
        mark: _,
        _urgent,
    } = saying(&body).await;
    let done = Ended {
        outcome: Outcome::Done.into(),
        text: CAME_TO.to_owned(),
        ..Ended::default()
    };
    let report = Report {
        key: act.key,
        retry: act.retry,
        what: Some(report::What::Ended(done)),
    };
    say(&mut host, W::Report(report));
    said(&mut client).await;
    assert_ne!(holding(&body, CAME_TO), Vec::<String>::new());
    // Nothing is set aside any more, and the disk is full.
    for name in ["reserve", "reserve-stops"] {
        let _ = std::fs::remove_file(body.join(name));
    }
    fill(&folder.join("filler"));
    for _ in 0..2 {
        let refused = client.forget(forget("once", "mind")).await.unwrap_err();
        assert_eq!(refused.code(), Code::ResourceExhausted);
    }
    std::fs::remove_file(folder.join("filler")).unwrap();

    // Another call, while what the first one took out is not yet written: done only when that is gone too.
    client.forget(forget("twice", "mind")).await.unwrap();
    assert_eq!(holding(&body, CAME_TO), Vec::<String>::new());
    let left = client.forget(forget("once", "mind")).await.unwrap();
    assert_eq!(left.into_inner().units_left, Vec::<String>::new());
    core.end().await;
}

#[cfg(target_os = "linux")]
#[test]
fn a_forgetting_that_a_full_disk_refused_is_not_begun_a_second_time() {
    let folder = tempfile::tempdir().unwrap();
    let mount = "mount -t tmpfs -o size=32m tmpfs \"$1\" && exec \"$2\" --exact forgets_again_and_again_on_a_full_disk --ignored --nocapture";
    let status = Command::new("unshare")
        .args(["-Urm", "sh", "-c", mount, "sh"])
        .arg(folder.path())
        .arg(std::env::current_exe().unwrap())
        .env(SMALL, folder.path())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_unit_that_the_spec_dropped_is_still_named() {
    let folder = tempfile::tempdir().unwrap();
    let erasing = [Addition::Kinds, Addition::Erase];
    let Saying {
        core,
        mut client,
        mut host,
        brain: _brain,
        act,
        mark: _,
        _urgent,
    } = saying_with(folder.path(), &erasing, "hi", "hello").await;
    is_done(&mut host, &act);
    said(&mut client).await;
    let mind = Plugin {
        name: "mind".to_owned(),
        remembers: true,
        ..Plugin::default()
    };
    let spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![mind],
        ..Spec::default()
    };
    let configure = ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces: 1,
    };
    client.configure(configure).await.unwrap();

    let left = client.forget(forget("once", "mind")).await.unwrap();
    assert_eq!(left.into_inner().units_left, ["desk"]);
    core.end().await;
}
