//! The loop with its two ways: a part over sockets and a part in the same program.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::io::{self, Read as _};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use adam_core_decide::{Joined, Part};
use adam_core_linux::store::StoreError;
use adam_core_linux::way::{Remote, Run, Seen, read_word, start, write_word};
use adam_link::word::Word as W;
use adam_link::{Alive, Hello, Stop, Word};

/// Long enough that a loaded machine does not make a test fail.
const SOON: Duration = Duration::from_secs(20);
/// The part is told that the core is there every quarter of this.
const LOST_AFTER_MS: u32 = 400;

struct Body {
    remote: Remote,
    seen: mpsc::Receiver<Seen>,
    run: Option<JoinHandle<Result<(), StoreError>>>,
    _folder: tempfile::TempDir,
}

impl Body {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let run = Run::open(folder.path(), |_| Ok(Vec::new())).unwrap();
        let remote = run.remote();
        let (sees, seen) = mpsc::channel();
        // Of the ways themselves the launcher's tests tell.
        let told = move |one| {
            if !matches!(one, Seen::Session { .. } | Seen::Closed { .. }) {
                drop(sees.send(one));
            }
        };
        let run = thread::spawn(move || run.run(told));
        Self {
            remote,
            seen,
            run: Some(run),
            _folder: folder,
        }
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        self.remote.end();
        self.run.take().unwrap().join().unwrap().unwrap();
    }
}

fn part() -> Part {
    Part {
        name: "arm".into(),
        lost_after_ms: 60_000,
        away_after_ms: 20_000,
        joined: Joined::All,
        shares_memory: false,
        remembers: false,
        reach: adam_link::Reach::Unspecified,
        may_halt: false,
        asks_to_register: false,
        unguarded: Vec::new(),
        trusted: Vec::new(),
    }
}

fn word(word: W) -> Word {
    Word { word: Some(word) }
}

fn hello() -> Word {
    word(W::Hello(Hello {
        versions: vec![1],
        max_word: 4096,
        lost_after_ms: LOST_AFTER_MS,
        ..Hello::default()
    }))
}

fn hear(socket: &mut UnixStream) -> io::Result<W> {
    socket.set_read_timeout(Some(SOON))?;
    Ok(read_word(socket, 1 << 20)?.word.unwrap())
}

#[test]
fn a_part_over_sockets_is_greeted_and_then_hears_that_the_core_is_there() {
    let body = Body::new();
    let (_, mut to) = body.remote.sockets(part()).unwrap();
    write_word(&mut to.sure, &hello()).unwrap();
    let W::Hello(answer) = hear(&mut to.sure).unwrap() else {
        panic!("no Hello");
    };
    assert_eq!(answer.versions, [1]);
    assert!(matches!(hear(&mut to.sure).unwrap(), W::Alive(_)));
}

#[test]
fn a_part_in_the_same_program_is_greeted() {
    let body = Body::new();
    let local = body.remote.local(part());
    local.say(hello());
    let answer = local.hear(SOON).unwrap();
    assert!(matches!(answer.word, Some(W::Hello(_))), "{answer:?}");
}

#[test]
fn when_the_loop_hangs_the_core_says_no_alive() {
    let body = Body::new();
    let local = body.remote.local(part());
    local.say(hello());
    assert!(local.hear(SOON).is_some());
    assert!(local.hear(SOON).is_some(), "no Alive before it hangs");

    let (hangs, hung) = mpsc::channel();
    let (go_on, wait) = mpsc::channel::<()>();
    body.remote.call(false, move |_| {
        hangs.send(()).unwrap();
        wait.recv().unwrap();
    });
    hung.recv_timeout(SOON).unwrap();
    // What was laid down before it hung is taken first.
    while local.hear(Duration::ZERO).is_some() {}
    let quiet = Duration::from_millis(u64::from(LOST_AFTER_MS));
    assert_eq!(local.hear(quiet), None);
    go_on.send(()).unwrap();
    assert!(local.hear(SOON).is_some(), "no Alive after it");
}

#[test]
fn a_call_that_is_urgent_comes_before_the_words_that_wait() {
    let body = Body::new();
    let (hangs, hung) = mpsc::channel();
    let (go_on, wait) = mpsc::channel::<()>();
    body.remote.call(false, move |_| {
        hangs.send(()).unwrap();
        wait.recv().unwrap();
    });
    hung.recv_timeout(SOON).unwrap();
    let (says, said) = mpsc::channel();
    let second = says.clone();
    body.remote
        .call(false, move |_| says.send("waiting").unwrap());
    body.remote
        .call(true, move |_| second.send("urgent").unwrap());
    go_on.send(()).unwrap();
    assert_eq!(said.recv_timeout(SOON).unwrap(), "urgent");
    assert_eq!(said.recv_timeout(SOON).unwrap(), "waiting");
}

#[test]
fn a_part_that_goes_is_seen_to_be_lost() {
    let body = Body::new();
    let (link, mut to) = body.remote.sockets(part()).unwrap();
    write_word(&mut to.sure, &hello()).unwrap();
    hear(&mut to.sure).unwrap();
    drop(to);
    let seen = body.seen.recv_timeout(SOON).unwrap();
    assert!(matches!(seen, Seen::Lost { link: of, .. } if of == link));
}

/// The urgent socket is for `Stop` and `Stopped`. Anything else on it would pass what waits.
#[test]
fn a_part_that_sends_another_word_the_urgent_way_is_cut_off() {
    let body = Body::new();
    for (said, cut) in [
        (word(W::Stop(Stop::default())), false),
        (word(W::Alive(Alive::default())), true),
    ] {
        let (_, mut to) = body.remote.sockets(part()).unwrap();
        write_word(&mut to.sure, &hello()).unwrap();
        hear(&mut to.sure).unwrap();
        write_word(&mut to.urgent, &said).unwrap();
        let until = Instant::now() + Duration::from_millis(u64::from(LOST_AFTER_MS) * 2);
        let mut ended = false;
        while !ended && Instant::now() < until {
            ended = hear(&mut to.sure).is_err();
        }
        assert_eq!(ended, cut, "{said:?}");
    }
}

#[test]
fn a_part_that_went_on_speaking_while_the_loop_stood_is_not_lost() {
    let body = Body::new();
    let local = body.remote.local(Part {
        lost_after_ms: 1_000,
        ..part()
    });
    local.say(hello());
    assert!(local.hear(SOON).is_some());
    body.remote
        .call(false, |_| thread::sleep(Duration::from_millis(1_500)));
    for _ in 0..20 {
        local.say(word(W::Alive(Alive::default())));
        thread::sleep(Duration::from_millis(100));
    }
    assert!(body.seen.try_recv().is_err());
}

/// Every wait ends with the loop: to say, to hear and to read.
#[test]
fn after_the_end_no_way_is_open_and_nobody_waits() {
    let folder = tempfile::tempdir().unwrap();
    let run = Run::open(folder.path(), |_| Ok(Vec::new())).unwrap();
    let remote = run.remote();
    let before = remote.local(part());
    let running = thread::spawn(move || run.run(|_| {}));
    remote.end();
    running.join().unwrap().unwrap();
    let (_, mut after) = remote.sockets(part()).unwrap();
    assert!(hear(&mut after.sure).is_err());
    let (done, is_done) = mpsc::channel();
    thread::spawn(move || {
        for _ in 0..100 {
            before.say(word(W::Alive(Alive::default())));
        }
        assert_eq!(before.hear(SOON), None);
        done.send(()).unwrap();
    });
    is_done.recv_timeout(SOON).unwrap();
}

#[test]
fn a_part_that_does_not_read_keeps_no_other_from_being_heard() {
    let body = Body::new();
    let (_, mut silent) = body.remote.sockets(part()).unwrap();
    write_word(&mut silent.sure, &hello()).unwrap();
    let local = body.remote.local(Part {
        name: "eye".into(),
        ..part()
    });
    local.say(hello());
    for _ in 0..4 {
        assert!(local.hear(SOON).is_some());
    }
}

/// The program says the word that its start information is, hears an answer, and shows its key. Then it ends,
/// which the core sees.
#[test]
fn a_program_that_is_started_has_its_way_its_start_and_its_key() {
    let body = Body::new();
    let mut info = Vec::new();
    write_word(&mut info, &hello()).unwrap();
    let mut program = Command::new("/bin/sh");
    program
        .args([
            "-c",
            "cat <&5 >&3; head -c 4 <&3 | wc -c; cat <&6; test -S /proc/$$/fd/4 && echo ' urgent'",
        ])
        .stdout(Stdio::piped());
    let (link, mut child) = start(&body.remote, part(), program, &info, b"secret").unwrap();
    let mut said = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(
        said.split_whitespace().collect::<Vec<_>>(),
        ["4", "secret", "urgent"]
    );
    let seen = body.seen.recv_timeout(SOON).unwrap();
    assert!(matches!(seen, Seen::Lost { link: of, .. } if of == link));
}
