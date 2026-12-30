// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

//! The program `adam-core`, with the test as its launcher and as every plugin.

#[path = "fake_body/body.rs"]
mod body;

use std::os::fd::AsRawFd;
use std::process::Stdio;
use std::time::{Duration, Instant};

use adam_contract::launcher::v1alpha1::{PluginNotStarted, core_to_launcher, launcher_to_core};
use adam_contract::plugin::v1alpha1::{
    HaltDone, Pong, RequestHalt, Role, core_to_plugin, halt_to_core, plugin_to_core, start_info,
};
use adam_core::journal::{Journal, Options};
use adam_sdk::session::Session;
use command_fds::{CommandFdExt, FdMapping};
use tokio::time::timeout;

use body::{Body, Launcher, Plug, WITHIN, command, hello, spec};

#[tokio::test]
async fn each_plugin_of_the_spec_is_started_with_two_sockets_and_welcomed() {
    let mut body = Body::new(&spec());
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;

    assert_eq!(brain.request.key, "model");
    assert_eq!(brain.request.program.as_ref().unwrap().path, "/opt/brain");
    let info = brain.request.info.as_ref().unwrap();
    let Some(start_info::Role::Brain(settings)) = &info.role else {
        panic!("not a brain");
    };
    assert!(settings.internet_limited);
    assert_eq!(voice.request.key, "");
    assert_eq!(voice.request.info.unwrap().secrets[0].name, "token");
    assert_eq!(voice.request.r#box.unwrap().secrets.len(), 1);

    // The brain's side is the SDK's session, which answers the pings itself.
    let session = Session::open(brain.main, brain.halt, hello(Role::Brain), []);
    let mut session = timeout(WITHIN, session).await.unwrap().unwrap();
    assert_eq!(session.welcome().ping_every_ms, 2000);
    assert_eq!(session.welcome().lost_after_ms, 8000);
    let served = tokio::spawn(async move { while session.next().await.is_ok() {} });
    // Longer than a plugin may be silent.
    let quiet = timeout(Duration::from_secs(10), async {
        loop {
            let (request, _) = launcher.next().await;
            if let core_to_launcher::Request::EndPlugin(end) = &request
                && end.plugin == "brain"
            {
                return;
            }
        }
    });
    assert!(quiet.await.is_err(), "a plugin that answers was ended");
    assert!(!served.is_finished());
}

#[tokio::test]
async fn a_halt_reaches_every_plugin_and_one_that_does_not_answer_is_ended() {
    let mut body = Body::new(&spec());
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));
    brain.hello().await;
    voice.hello().await;

    // The brain has no right to halt; the voice has.
    let request = halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    });
    brain.say_on_halt(request.clone()).await;
    let nothing = timeout(Duration::from_millis(500), voice.halt.1.receive());
    assert!(nothing.await.is_err(), "halted without the right");

    voice.say_on_halt(request).await;
    let epoch = brain.halted().await;
    assert_eq!(voice.halted().await, epoch);
    let done = halt_to_core::Message::HaltDone(HaltDone {
        epoch,
        ..HaltDone::default()
    });
    voice.say_on_halt(done).await;
    // An answer to another halt is none.
    let old = halt_to_core::Message::HaltDone(HaltDone {
        epoch: epoch + 7,
        ..HaltDone::default()
    });
    brain.say_on_halt(old).await;
    let sent = Instant::now();
    let end = launcher.end().await;
    assert_eq!((end.plugin.as_str(), end.grace_ms), ("brain", 0));
    assert!(sent.elapsed() < Duration::from_secs(5));

    // Its next start hears of the halt at once, and so does one of a core that is started anew.
    launcher.ended("brain", &brain.instance).await;
    let mut again = Plug::new(launcher.start().await);
    assert_ne!(again.instance, brain.instance);
    again.hello().await;
    again.halted().await;

    body.kill();
    body.start();
    let mut launcher_of_new = body.launcher().await;
    launcher_of_new.running = launcher.running.clone();
    let mut ended = vec![
        launcher_of_new.end().await.instance,
        launcher_of_new.end().await.instance,
    ];
    ended.sort();
    let mut left = vec![again.instance.clone(), voice.instance.clone()];
    left.sort();
    assert_eq!(ended, left);
    let [brain, _voice] = launcher_of_new.start_both().await;
    let mut brain = Plug::new(brain);
    brain.hello().await;
    brain.halted().await;
}

#[tokio::test]
async fn a_plugin_that_answers_no_ping_is_ended_within_ten_seconds_and_started_again() {
    let mut body = Body::new(&spec());
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));
    brain.hello().await;
    voice.hello().await;
    let silent_from = Instant::now();
    let answering = tokio::spawn(async move {
        loop {
            if let Some(core_to_plugin::Message::Ping(ping)) = voice.hear().await {
                let pong = Pong {
                    number: ping.number,
                };
                voice.say(plugin_to_core::Message::Pong(pong)).await;
            }
        }
    });
    let end = launcher.end().await;
    assert_eq!(end.plugin, "brain");
    assert!(silent_from.elapsed() <= Duration::from_secs(10));
    launcher.ended("brain", &brain.instance).await;
    let again = launcher.start().await;
    assert_eq!(again.request.plugin, "brain");
    assert!(!answering.is_finished());
}

#[tokio::test]
async fn a_line_that_the_log_does_not_take_ends_nothing() {
    let mut body = Body::new(&spec());
    body.start_with_a_full_log();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));
    brain.hello().await;
    voice.hello().await;

    // The brain has no right to halt, which the core says in its log.
    let request = halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    });
    brain.say_on_halt(request.clone()).await;
    voice.say_on_halt(request).await;
    assert_eq!(brain.halted().await, voice.halted().await);
}

#[tokio::test]
async fn a_plugin_that_breaks_the_contract_is_refused_or_ended() {
    let mut body = Body::new(&spec());
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, voice) = (Plug::new(brain), Plug::new(voice));

    let wrong = hello(Role::Connection);
    brain.say(plugin_to_core::Message::Hello(wrong)).await;
    let Some(core_to_plugin::Message::HelloRefused(refused)) = brain.hear().await else {
        panic!("expected a refusal");
    };
    assert!(refused.reason.contains("role"));
    assert!(brain.hear().await.is_none(), "the socket stayed open");
    let end = launcher.end().await;
    assert_eq!(end.instance, brain.instance);

    // One that closes its socket.
    let name = voice.name.clone();
    drop(voice);
    let end = launcher.end().await;
    assert_eq!(end.plugin, name);
}

#[tokio::test]
async fn a_plugin_that_sends_what_its_role_does_not_send_is_ended() {
    let mut body = Body::new(&spec());
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, _voice] = launcher.start_both().await;
    let mut brain = Plug::new(brain);
    brain
        .say(plugin_to_core::Message::Hello(hello(Role::Brain)))
        .await;
    let Some(core_to_plugin::Message::Welcome(_)) = brain.hear().await else {
        panic!("expected a welcome");
    };

    let reach = plugin_to_core::Message::UnitReach(Default::default());
    brain.say(reach).await;

    // At once: one that answers no ping is ended too, but only later.
    let end = tokio::time::timeout(Duration::from_secs(5), launcher.end())
        .await
        .unwrap();
    assert_eq!(end.instance, brain.instance);
}

#[tokio::test]
async fn what_the_launcher_ended_meanwhile_is_started_again() {
    let mut body = Body::new(&spec());
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let refused = PluginNotStarted {
        plugin: "brain".to_owned(),
        instance: brain.request.instance.clone(),
        reason: "no such program".to_owned(),
    };
    launcher
        .send(launcher_to_core::Message::PluginNotStarted(refused))
        .await;
    launcher.running.retain(|running| running.plugin != "brain");
    // Kept, so that its sockets stay open.
    let again = launcher.start().await;
    assert_eq!(again.request.plugin, "brain");

    // Its connection ends, and the voice with it unseen.
    let mut running = launcher.running.clone();
    running.retain(|running| running.plugin != "voice");
    drop(launcher);
    let mut launcher = body.launcher().await;
    launcher.running = running;
    let started = launcher.start().await;
    assert_eq!(started.request.plugin, "voice");
    assert_ne!(started.request.instance, voice.request.instance);
}

#[tokio::test]
async fn sigterm_ends_the_plugins_and_then_the_core() {
    let mut body = Body::new(&spec());
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    body.signal(nix::sys::signal::Signal::SIGTERM);
    for _ in 0..2 {
        let end = launcher.end().await;
        assert!(end.grace_ms > 0);
        launcher.ended(&end.plugin, &end.instance).await;
    }
    assert!(body.exit().await.success());
    drop((brain, voice));
}

#[tokio::test]
async fn only_a_core_that_was_killed_leaves_a_gap_in_the_events() {
    let mut body = Body::new(&spec());
    let mut before = 0;
    for _ in 0..2 {
        body.start();
        let mut launcher = body.launcher().await;
        let _plugins = launcher.start_both().await;
        body.signal(nix::sys::signal::Signal::SIGTERM);
        for _ in 0..2 {
            let end = launcher.end().await;
            launcher.ended(&end.plugin, &end.instance).await;
        }
        assert!(body.exit().await.success());
        let (events, gaps) = body.events();
        assert!(events.len() > before, "it kept no event");
        assert!(gaps.is_empty(), "{gaps:?}");
        before = events.len();
    }

    for _ in 0..2 {
        body.start();
        let mut launcher = body.launcher().await;
        let _plugins = launcher.start_both().await;
        body.kill();
    }
    let (events, gaps) = body.events();
    assert!(events.len() > before, "it kept no event");
    assert_eq!(gaps.len(), 1, "{gaps:?}");
}

#[tokio::test]
async fn the_end_of_the_parents_pipe_ends_the_core_and_the_pipe_goes_no_further() {
    let mut body = Body::new(&spec());
    let (reading, writing) = std::io::pipe().unwrap();
    let mut command = command(body.folder.path());
    command.args(["--parent-fd", "9"]);
    command
        .fd_mappings(vec![FdMapping {
            parent_fd: reading.into(),
            child_fd: 9,
        }])
        .unwrap();
    body.core = Some(command.spawn().unwrap());
    drop(command);
    let mut launcher = body.launcher().await;
    let [_brain, _voice] = launcher.start_both().await;

    let id = body.core.as_ref().unwrap().id();
    let info = std::fs::read_to_string(format!("/proc/{id}/fdinfo/9")).unwrap();
    let flags = info.lines().find_map(|line| line.strip_prefix("flags:"));
    let flags = u32::from_str_radix(flags.unwrap().trim(), 8).unwrap();
    assert!(flags & 0o2_000_000 != 0, "a child would inherit the pipe");

    assert!(body.core.as_mut().unwrap().try_wait().unwrap().is_none());
    drop(writing);
    for _ in 0..2 {
        let end = launcher.end().await;
        launcher.ended(&end.plugin, &end.instance).await;
    }
    assert!(body.exit().await.success());
}

#[test]
fn a_parent_fd_that_is_no_inherited_pipe_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(folder.path().join("file")).unwrap();
    assert!(file.as_raw_fd() > 2);
    for number in ["0", "2", "900", "x"] {
        let status = command(folder.path())
            .args(["--parent-fd", number])
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!status.success(), "{number}");
    }
}

fn halt_request() -> halt_to_core::Message {
    halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    })
}

/// Makes the core stop itself before it writes the first halt.
fn stop_before_the_halt_is_written(body: &Body) {
    let file = body.folder.path().join("stop/core/stop-at");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "halt.before 1").unwrap();
}

async fn both(body: &mut Body) -> (Launcher, Plug, Plug) {
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));
    brain.hello().await;
    voice.hello().await;
    (launcher, brain, voice)
}

/// No end of a plugin is asked for in this time.
async fn nothing_ended(launcher: &mut Launcher, time: Duration) {
    let ended = timeout(time, async {
        loop {
            if let (core_to_launcher::Request::EndPlugin(end), _) = launcher.next().await {
                return end.plugin;
            }
        }
    });
    if let Ok(plugin) = ended.await {
        panic!("`{plugin}` was ended");
    }
}

/// Answers every ping, for as long as the socket is open.
fn answering(mut plug: Plug) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(message) = plug.hear().await {
            if let core_to_plugin::Message::Ping(ping) = message {
                let pong = Pong {
                    number: ping.number,
                };
                plug.say(plugin_to_core::Message::Pong(pong)).await;
            }
        }
    })
}

#[tokio::test]
async fn a_halt_goes_out_before_the_disk_has_it_and_its_answer_after() {
    let mut body = Body::new(&spec());
    let (mut launcher, mut brain, mut voice) = both(&mut body).await;
    stop_before_the_halt_is_written(&body);
    voice.say_on_halt(halt_request()).await;

    // The core stands still in front of the disk. The other one has its halt.
    let epoch = brain.halted().await;
    let early = timeout(Duration::from_secs(4), voice.halt.1.receive()).await;
    assert!(early.is_err(), "answered before the halt is on the disk");
    let done = halt_to_core::Message::HaltDone(HaltDone {
        epoch,
        ..HaltDone::default()
    });
    brain.say_on_halt(done.clone()).await;

    // The time it stood still is not held against the one that answered meanwhile.
    body.signal(nix::sys::signal::Signal::SIGCONT);
    assert_eq!(voice.halted().await, epoch);
    voice.say_on_halt(done).await;
    let _brain = answering(brain);
    let _voice = answering(voice);
    nothing_ended(&mut launcher, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn a_core_that_stood_still_ends_no_plugin_for_it() {
    let mut body = Body::new(&spec());
    let (mut launcher, brain, voice) = both(&mut body).await;
    let _brain = answering(brain);
    let _voice = answering(voice);
    body.signal(nix::sys::signal::Signal::SIGSTOP);
    tokio::time::sleep(Duration::from_secs(10)).await;
    body.signal(nix::sys::signal::Signal::SIGCONT);
    nothing_ended(&mut launcher, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn the_one_that_asked_gets_no_halt_that_the_disk_did_not_take() {
    let mut body = Body::new(&spec());
    // A journal that refuses the write of a halt, made before the core has it for itself.
    let folder = body.folder.path().join("core");
    drop(Journal::open(&folder, Options::default()).unwrap());
    let journal = rusqlite::Connection::open(folder.join("journal.db")).unwrap();
    journal
        .execute_batch(
            "CREATE TRIGGER no_halt BEFORE UPDATE ON body BEGIN SELECT RAISE(ABORT, 'no'); END",
        )
        .unwrap();
    drop(journal);
    let (_launcher, mut brain, mut voice) = both(&mut body).await;
    voice.say_on_halt(halt_request()).await;
    brain.halted().await;
    let answer = timeout(Duration::from_secs(2), voice.halt.1.receive()).await;
    assert!(answer.is_err(), "answered without the halt on the disk");
}

#[tokio::test]
async fn a_word_on_the_halt_socket_before_hello_ends_the_plugin() {
    let mut body = Body::new(&spec());
    body.start();
    let mut launcher = body.launcher().await;
    let [_brain, voice] = launcher.start_both().await;
    let mut voice = Plug::new(voice);
    voice.say_on_halt(halt_request()).await;
    assert_eq!(launcher.end().await.plugin, "voice");
}

#[tokio::test]
async fn a_core_that_stops_starts_nothing_again_and_waits_ten_seconds_at_most() {
    let mut body = Body::new(&spec());
    let (mut launcher, brain, voice) = both(&mut body).await;
    let asked = Instant::now();
    body.signal(nix::sys::signal::Signal::SIGTERM);
    let first = launcher.end().await;
    launcher.end().await;
    // Only one of them is ever said to be gone.
    launcher.ended(&first.plugin, &first.instance).await;
    let after = timeout(Duration::from_secs(3), launcher.next()).await;
    assert!(after.is_err(), "asked for something while it stops");
    assert!(body.exit().await.success());
    let took = asked.elapsed();
    assert!(
        took >= Duration::from_secs(9) && took < Duration::from_secs(15),
        "{took:?}"
    );
    drop((brain, voice));
}

#[test]
fn a_mistyped_folder_becomes_no_body() {
    let above = tempfile::tempdir().unwrap();
    let mistyped = above.path().join("mistyped");
    let out = command(&mistyped).output().unwrap();
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("mistyped"), "{said}");
    assert!(!mistyped.exists());
}
