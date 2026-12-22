//! Questions 4 and 5: a stop that overtakes queued actions, and an answer cut off by new input.
use crate::common::*;
use crate::links::{Rx, SockRx, SockTx, Tx};
use crate::pb::Event;
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, mpsc};

const ACTION: u32 = 0;
const END: u32 = 1;
const ACK: u32 = 2;
const STOP: u32 = 3;
const QUEUED: u64 = 1000;
const WINDOW: i64 = 8;

/// The brain's own outbox: actions in order, a stop at the front, an optional credit window.
#[derive(Default)]
struct Outbox { q: Mutex<(VecDeque<Event>, i64)>, cv: Condvar }

/// Modes: fifo (stop waits its turn), socket (own control socket), shm (shared epoch word),
/// drain (one socket, the output reads eagerly), credit (at most 8 unanswered actions in flight).
/// In all but fifo an action whose epoch is older than the last stop is dropped, not run.
pub fn stop_brain(mode: &str, stops: u64, act: RawFd, ctl: RawFd, shm: RawFd) {
    let (mut tx, mut ctl_tx) = (SockTx::new(act), SockTx::new(ctl));
    let mut back = SockRx::new(unsafe { libc::dup(act) });
    let word = unsafe { &*(map(shm, 4096, true) as *const [AtomicU64; 2]) };
    let credit = mode == "credit";
    let ob = Arc::new(Outbox { q: Mutex::new((VecDeque::new(), if credit { WINDOW } else { i64::MAX / 2 })), cv: Condvar::new() });
    let (stopped_tx, stopped) = mpsc::channel();
    let o = ob.clone();
    std::thread::spawn(move || while let Some(e) = back.try_recv() {
        if e.kind == ACK { o.q.lock().unwrap().1 += 1; o.cv.notify_one(); } else { let _ = stopped_tx.send(()); }
    });
    let o = ob.clone();
    let sender = std::thread::spawn(move || loop {
        let mut g = o.q.lock().unwrap();
        while g.0.front().is_none_or(|e| e.kind == ACTION && g.1 <= 0) { g = o.cv.wait(g).unwrap(); }
        let e = g.0.pop_front().unwrap();
        if e.kind == ACTION { g.1 -= 1; }
        drop(g);
        tx.send(&e);
        if e.kind == END { return; }
    });
    for r in 0..stops {
        {
            let mut g = ob.q.lock().unwrap();
            g.0.extend((0..QUEUED).map(|seq| Event { seq, epoch: r, payload: vec![1; 200], ..Default::default() }));
        }
        ob.cv.notify_one();
        std::thread::sleep(std::time::Duration::from_micros(3000 + r * 37 % 100)); // the output is busy by now
        let t0 = now();
        let stop = Event { kind: STOP, epoch: r + 1, t0, ..Default::default() };
        match mode {
            "fifo" => ob.q.lock().unwrap().0.push_back(stop),
            "socket" => ctl_tx.send(&stop),
            "shm" => { word[1].store(t0, SeqCst); word[0].store(r + 1, SeqCst); }
            _ => ob.q.lock().unwrap().0.push_front(stop),
        }
        ob.cv.notify_one();
        if mode != "fifo" { ob.q.lock().unwrap().0.retain(|e| e.kind != ACTION); }
        stopped.recv().unwrap();
    }
    ob.q.lock().unwrap().0.push_back(Event { kind: END, ..Default::default() });
    ob.cv.notify_one();
    sender.join().unwrap();
}

pub fn stop_output(mode: &str, exec_us: u64, act: RawFd, ctl: RawFd, shm: RawFd) {
    let mut back = SockTx::new(unsafe { libc::dup(act) });
    let rx = SockRx::new(act);
    set_nonblock(ctl);
    let mut ctl_rx = SockRx::new(ctl);
    let word = unsafe { &*(map(shm, 4096, true) as *const [AtomicU64; 2]) };
    let (mut epoch, mut lat, mut stale, mut started) = (0u64, Vec::new(), 0u64, Vec::new());
    // drain: a thread empties the socket into memory and publishes a stop at once.
    let seen = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
    let (qtx, qrx) = mpsc::channel();
    let mut direct = Some(rx.0.get_ref().as_raw_fd());
    let mut rx = Some(rx);
    if mode == "drain" {
        let (s, mut r) = (seen.clone(), rx.take().unwrap());
        direct = None;
        std::thread::spawn(move || while let Some(e) = r.try_recv() {
            if e.kind == STOP { s.1.store(e.t0, SeqCst); s.0.store(e.epoch, SeqCst); }
            if qtx.send(e).is_err() { break; }
        });
    }
    loop {
        // Take a stop if there is one, before the next action.
        let mut stop = None;
        match mode {
            "socket" => {
                // Asleep with nothing to do: wait for either socket.
                let r = rx.as_mut().unwrap();
                if r.0.buffer().is_empty() {
                    let mut p = [direct.unwrap(), ctl].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
                    unsafe { libc::poll(p.as_mut_ptr(), 2, -1) };
                    if p[0].revents == 0 && p[1].revents != 0 { stop = ctl_rx.try_recv().map(|e| (e.epoch, e.t0)); }
                }
                if stop.is_none() { stop = ctl_rx.try_recv().map(|e| (e.epoch, e.t0)); }
            }
            "shm" if word[0].load(SeqCst) > epoch => stop = Some((word[0].load(SeqCst), word[1].load(SeqCst))),
            "drain" if seen.0.load(SeqCst) > epoch => stop = Some((seen.0.load(SeqCst), seen.1.load(SeqCst))),
            _ => {}
        }
        let mut handle = |ep: u64, t0: u64, started: &mut Vec<u64>, epoch: &mut u64| {
            lat.push((now() - t0) as i64);
            stale += started.iter().filter(|&&t| t > t0).count() as u64;
            started.clear();
            *epoch = ep;
            back.send(&Event { kind: STOP, ..Default::default() });
        };
        if let Some((ep, t0)) = stop { handle(ep, t0, &mut started, &mut epoch); continue; }
        let e = match rx.as_mut() { Some(r) => r.recv(), None => qrx.recv().unwrap() };
        match e.kind {
            END => break,
            STOP => if e.epoch > epoch { handle(e.epoch, e.t0, &mut started, &mut epoch) },
            _ => {
                if mode == "fifo" || e.epoch >= epoch {
                    // Checked again after a blocking read, so a stop that came meanwhile counts.
                    started.push(now());
                    spin_ns(exec_us * 1000);
                }
                if mode == "credit" { back.send(&Event { kind: ACK, ..Default::default() }); }
            }
        }
    }
    let n = lat.len() as f64;
    println!("{}", serde_json::json!({"stop": stats(&mut lat), "stale_per_stop": stale as f64 / n}));
}

pub fn stop(mode: &str, exec_us: u64, stops: u64, load: bool) -> serde_json::Value {
    let mut out = serde_json::json!({"bench": "stop", "kind": mode, "exec_us": exec_us});
    let ((a, b), (c, d), m) = (socketpair(), socketpair(), memfd(4096));
    let meter = Meter::start(load);
    let o = role(&args!["stop-output", mode, exec_us, b, d, m]).spawn().unwrap();
    let k = role(&args!["stop-brain", mode, stops, a, c, m]).spawn().unwrap();
    [a, b, c, d, m].into_iter().for_each(close);
    finish(vec![o, k], &mut out);
    meter.stop(&mut out);
    out
}

// ---- streaming ----
pub fn stream_input(rounds: u64, tx: RawFd) {
    let mut tx = SockTx::new(tx);
    for r in 1..=rounds {
        std::thread::sleep(std::time::Duration::from_micros(45_000 + r * 7919 % 10_000));
        tx.send(&Event { epoch: r, t0: now(), payload: vec![1; 200], ..Default::default() });
    }
    std::thread::sleep(std::time::Duration::from_millis(50));
    tx.send(&Event { kind: END, ..Default::default() });
}
/// Generates pieces of the current answer every `gap_us`; new input starts a new answer.
/// `cancel` also tells the output, on its control socket, that older answers are void.
pub fn stream_brain(cancel: bool, gap_us: u64, inp: RawFd, out: RawFd, ctl: RawFd) {
    let cur = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
    let c = cur.clone();
    std::thread::spawn(move || {
        let mut tx = SockTx::new(out);
        let mut seq = 0;
        loop {
            let e = c.0.load(SeqCst);
            tx.send(&Event { seq, epoch: e, t0: c.1.load(SeqCst), payload: vec![2; 200], ..Default::default() });
            seq += 1;
            std::thread::sleep(std::time::Duration::from_micros(gap_us));
        }
    });
    let (mut rx, mut ctl) = (SockRx::new(inp), SockTx::new(ctl));
    loop {
        let e = rx.recv();
        if e.kind == END { ctl.send(&e); std::process::exit(0); }
        cur.1.store(e.t0, SeqCst);
        cur.0.store(e.epoch, SeqCst);
        if cancel { ctl.send(&Event { kind: STOP, epoch: e.epoch, t0: e.t0, ..Default::default() }); }
    }
}
pub fn stream_output(rounds: u64, play_us: u64, inp: RawFd, ctl: RawFd) {
    let (mut rx, mut ctl) = (SockRx::new(inp), SockRx::new(ctl));
    let void_before = Arc::new(AtomicU64::new(0));
    let v = void_before.clone();
    std::thread::spawn(move || while let Some(e) = ctl.try_recv() { if e.kind == STOP { v.store(e.epoch, SeqCst); } });
    let mut plays: Vec<(u64, u64)> = Vec::new(); // (epoch, start)
    let mut t0 = vec![0u64; rounds as usize + 2];
    while let Some(e) = rx.try_recv() {
        t0[e.epoch as usize] = e.t0;
        if e.epoch < void_before.load(SeqCst) { continue; }
        plays.push((e.epoch, now()));
        if play_us > 0 { spin_ns(play_us * 1000); }
    }
    let (mut late, mut stale, mut n) = (Vec::new(), 0u64, 0u64);
    for r in 1..=rounds {
        let t = t0[r as usize];
        if t == 0 { continue; } // the answer never reached the output before the end
        n += 1;
        let after: Vec<u64> = plays.iter().filter(|p| p.0 < r && p.1 > t).map(|p| p.1 - t).collect();
        stale += after.len() as u64;
        late.push(after.iter().max().copied().unwrap_or(0) as i64);
    }
    println!("{}", serde_json::json!({"last_stale": stats(&mut late), "stale_per_cut": stale as f64 / n as f64, "answers_seen": n}));
}
pub fn stream(cancel: bool, gap_us: u64, play_us: u64, rounds: u64, load: bool) -> serde_json::Value {
    let mut out = serde_json::json!({"bench": "stream", "kind": if cancel { "cancel" } else { "stop-sending" }, "gap_us": gap_us, "play_us": play_us});
    let m = Meter::start(load); // before the sockets exist, or the load process would inherit them
    let ((a, b), (c, d), (e, f)) = (socketpair(), socketpair(), socketpair());
    // The brain's exit must close the piece socket, so nobody else may keep its ends open.
    let cx = |fds: &[RawFd], on: bool| fds.iter().for_each(|&x| { unsafe { libc::fcntl(x, libc::F_SETFD, if on { libc::FD_CLOEXEC } else { 0 }) }; });
    let all = [a, b, c, d, e, f];
    cx(&all, true);
    cx(&[d, f], false);
    let o = role(&args!["stream-output", rounds, play_us, d, f]).spawn().unwrap();
    cx(&all, true);
    cx(&[b, c, e], false);
    let k = role(&args!["stream-brain", cancel, gap_us, b, c, e]).spawn().unwrap();
    cx(&all, true);
    cx(&[a], false);
    let i = role(&args!["stream-input", rounds, a]).spawn().unwrap();
    all.into_iter().for_each(close);
    finish(vec![o, k, i], &mut out);
    m.stop(&mut out);
    out
}
