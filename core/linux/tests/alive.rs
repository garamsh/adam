//! The core says that it is there while the disk has much left to write.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[expect(dead_code, reason = "the packages of other tests are not used here")]
#[path = "../../decide/tests/body/package.rs"]
mod package;

use std::thread;
use std::time::{Duration, Instant};

use adam_core_decide::{Joined, Kind, Part};
use adam_core_linux::way::{Local, Run};
use adam_link::{word::Word as W, *};
fn part(name: &str) -> Part {
    Part {
        name: name.into(),
        lost_after_ms: 60_000,
        away_after_ms: 20_000,
        joined: Joined::All,
        shares_memory: false,
        remembers: false,
        reach: adam_link::Reach::Unspecified,
        may_halt: false,
        asks_to_register: false,
        unguarded: vec![],
        trusted: vec![],
    }
}
fn w(w: W) -> Word {
    Word { word: Some(w) }
}
fn hello(uses: Vec<Use>) -> Word {
    w(W::Hello(Hello {
        versions: vec![1],
        max_word: 4096,
        lost_after_ms: 60_000,
        uses,
        ..Default::default()
    }))
}
fn until<T>(l: &Local, f: impl Fn(W) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < end, "nothing came");
        if let Some(x) = l
            .hear(Duration::from_secs(1))
            .and_then(|x| x.word)
            .and_then(&f)
        {
            return x;
        }
    }
}
#[test]
fn alive_goes_on_while_writes_wait() {
    let kind = Kind::parse(&package::limb()).unwrap();
    // Not in the memory of the machine: the writes are to take their time.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let run = Run::open(dir.path(), |_| Ok(vec![kind.clone()])).unwrap();
    let remote = run.remote();
    let h = thread::spawn(move || run.run(|_| {}));
    let arm = remote.local(part("arm"));
    arm.say(hello(vec![]));
    let limits = Limits {
        safe_within_ms: 10,
        max_open: 200,
        max_arguments: 64,
        dead_within_ms: 50,
        guard: Guard::DeviceTimeout.into(),
        ..Default::default()
    };
    let device = Device {
        number: 7,
        name: "left".into(),
        kind: Some(kind.version()),
        limits: Some(limits),
        state: DeviceState::Ready.into(),
        ..Default::default()
    };
    arm.say(w(W::Register(Register {
        unit: Some(Unit::default()),
        devices: vec![device],
        more: false,
    })));
    let mind = remote.local(part("mind"));
    mind.say(hello(vec![Use {
        kind: kind.name.clone(),
        holds: true,
        ..Default::default()
    }]));
    let origin = until(&mind, |x| match x {
        W::Hello(h) => Some(h.origin),
        _ => None,
    });
    let dev = until(&mind, |x| match x {
        W::Register(r) => r.devices.last().map(|d| d.number),
        _ => None,
    });
    let watcher = remote.local(part("watcher"));
    let mut h2 = hello(vec![]);
    if let Some(W::Hello(x)) = &mut h2.word {
        x.lost_after_ms = 200;
    }
    watcher.say(h2);
    until(&watcher, |x| match x {
        W::Hello(_) => Some(()),
        _ => None,
    });
    let gap = |for_ms: u64| {
        let (begin, mut last, mut most) = (Instant::now(), Instant::now(), Duration::ZERO);
        while begin.elapsed() < Duration::from_millis(for_ms) {
            if let Some(Word {
                word: Some(W::Alive(_)),
            }) = watcher.hear(Duration::from_millis(5))
            {
                last = Instant::now();
            }
            most = most.max(last.elapsed());
            watcher.say(w(W::Alive(Alive {
                now_us: begin.elapsed().as_micros() as u64 + 1,
            })));
        }
        most
    };
    let quiet = gap(1000);
    for number in 1..=200u64 {
        mind.say(w(W::Act(Act {
            device: dev,
            r#type: 3,
            key: Some(Key { origin, number }),
            epoch: u32::MAX,
            ..Default::default()
        })));
    }
    let busy = gap(3000);
    let mut acts = 0;
    // Each waits for its write, so on a loaded machine the next one is a while.
    while acts < 200 {
        let Some(x) = arm.hear(Duration::from_secs(10)) else {
            break;
        };
        if matches!(x.word, Some(W::Act(_))) {
            acts += 1;
        }
    }
    remote.end();
    h.join().unwrap().unwrap();
    assert_eq!(acts, 200);
    // It took seconds when `Alive` waited behind the writes, and the room is for a loaded machine.
    assert!(
        busy < Duration::from_millis(600),
        "busy {busy:?} quiet {quiet:?}"
    );
}
