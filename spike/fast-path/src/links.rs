//! The blocking event links: socket, own shared-memory ring, iceoryx2. Every one carries the
//! same protobuf bytes, so only the transport differs.
use crate::common::*;
use crate::pb::Event;
use iceoryx2::port::update_connections::UpdateConnections;
use iceoryx2::prelude::*;
use prost::Message;
use std::io::{BufReader, Read, Write};
use std::os::fd::{FromRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*, fence};

pub trait Tx: Send {
    fn send(&mut self, e: &Event);
}
pub trait Rx: Send {
    fn recv(&mut self) -> Event;
}

// ---- Unix socket, 4-byte little-endian length then protobuf ----
pub struct SockTx(pub UnixStream, Vec<u8>);
pub struct SockRx(pub BufReader<UnixStream>, Vec<u8>);
pub fn sock(fd: RawFd) -> UnixStream {
    unsafe { UnixStream::from_raw_fd(fd) }
}
impl SockTx {
    pub fn new(fd: RawFd) -> Self { SockTx(sock(fd), Vec::new()) }
}
impl SockRx {
    pub fn new(fd: RawFd) -> Self { SockRx(BufReader::with_capacity(65536, sock(fd)), Vec::new()) }
    pub fn try_recv(&mut self) -> Option<Event> {
        let mut l = [0; 4];
        self.0.read_exact(&mut l).ok()?;
        self.1.resize(u32::from_le_bytes(l) as usize, 0);
        self.0.read_exact(&mut self.1).ok()?;
        Some(Event::decode(&self.1[..]).unwrap())
    }
}
pub fn frame(e: &Event, b: &mut Vec<u8>) {
    b.clear();
    b.extend_from_slice(&(e.encoded_len() as u32).to_le_bytes());
    e.encode(b).unwrap();
}
impl Tx for SockTx {
    fn send(&mut self, e: &Event) {
        frame(e, &mut self.1);
        self.0.write_all(&self.1).unwrap();
    }
}
impl Rx for SockRx {
    fn recv(&mut self) -> Event { self.try_recv().expect("peer closed") }
}

// ---- Own ring: one producer, one consumer, fixed slots in a memfd ----
const SLOTS: u64 = 1024;
const SLOT: usize = 4096 + 256;
pub const RING_BYTES: usize = 4096 + SLOTS as usize * SLOT;
#[repr(C, align(64))]
struct Line<T>(T);
#[repr(C)]
struct Head {
    head: Line<AtomicU64>,
    tail: Line<AtomicU64>,
    rx_sleeps: Line<AtomicU32>,
    tx_sleeps: Line<AtomicU32>,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Wake { Futex, Eventfd }
pub struct Ring { h: &'static Head, data: *mut u8, wake: Wake, efd: RawFd, spin_ns: u64, buf: Vec<u8> }
unsafe impl Send for Ring {}
impl Ring {
    pub fn new(fd: RawFd, efd: RawFd, wake: Wake, spin_ns: u64) -> Self {
        let p = map(fd, RING_BYTES, true);
        Ring { h: unsafe { &*(p as *const Head) }, data: unsafe { p.add(4096) }, wake, efd, spin_ns, buf: Vec::new() }
    }
    fn slot(&self, i: u64) -> *mut u8 { unsafe { self.data.add((i % SLOTS) as usize * SLOT) } }
    /// Sleep until `ready`, announcing it in `flag` first so that the peer only makes a wake call when needed.
    fn wait(&self, flag: &AtomicU32, efd_ok: bool, ready: impl Fn() -> bool) {
        if self.spin_ns > 0 {
            let end = now() + self.spin_ns;
            while now() < end {
                if ready() { return; }
                std::hint::spin_loop();
            }
        }
        while !ready() {
            flag.store(1, SeqCst);
            fence(SeqCst);
            if ready() { flag.store(0, SeqCst); return; }
            if self.wake == Wake::Eventfd && efd_ok {
                let mut v = 0u64;
                unsafe { libc::read(self.efd, &mut v as *mut _ as *mut _, 8) };
            } else {
                futex_wait(flag, 1);
            }
        }
    }
    fn wake(&self, flag: &AtomicU32, efd_ok: bool) {
        fence(SeqCst);
        if flag.load(SeqCst) == 1 && flag.swap(0, SeqCst) == 1 {
            if self.wake == Wake::Eventfd && efd_ok {
                let v = 1u64;
                unsafe { libc::write(self.efd, &v as *const _ as *const _, 8) };
            } else {
                futex_wake(flag);
            }
        }
    }
}
impl Tx for Ring {
    fn send(&mut self, e: &Event) {
        let h = self.h.head.0.load(Relaxed);
        self.wait(&self.h.tx_sleeps.0, false, || h - self.h.tail.0.load(Acquire) < SLOTS);
        self.buf.clear();
        e.encode(&mut self.buf).unwrap();
        assert!(self.buf.len() + 4 <= SLOT);
        unsafe {
            let s = self.slot(h);
            (s as *mut u32).write(self.buf.len() as u32);
            std::ptr::copy_nonoverlapping(self.buf.as_ptr(), s.add(4), self.buf.len());
        }
        self.h.head.0.store(h + 1, Release);
        self.wake(&self.h.rx_sleeps.0, true);
    }
}
impl Rx for Ring {
    fn recv(&mut self) -> Event {
        let t = self.h.tail.0.load(Relaxed);
        self.wait(&self.h.rx_sleeps.0, true, || self.h.head.0.load(Acquire) > t);
        let e = unsafe {
            let s = self.slot(t);
            Event::decode(std::slice::from_raw_parts(s.add(4), (s as *const u32).read() as usize)).unwrap()
        };
        self.h.tail.0.store(t + 1, Release);
        self.wake(&self.h.tx_sleeps.0, false);
        e
    }
}

// ---- iceoryx2: publish-subscribe for the bytes, its event service for the wake ----
type S = ipc_threadsafe::Service;
pub struct IoxTx { p: iceoryx2::port::publisher::Publisher<S, [u8], ()>, n: iceoryx2::port::notifier::Notifier<S>, buf: Vec<u8>, _node: Node<S> }
pub struct IoxRx { s: iceoryx2::port::subscriber::Subscriber<S, [u8], ()>, l: iceoryx2::port::listener::Listener<S>, _node: Node<S> }
macro_rules! iox_services {
    ($name:expr) => {{
        let node = NodeBuilder::new().create::<S>().unwrap();
        let ps = node.service_builder(&$name.try_into().unwrap()).publish_subscribe::<[u8]>()
            .enable_safe_overflow(false).subscriber_max_buffer_size(1024).history_size(0)
            .open_or_create().unwrap();
        let ev = node.service_builder(&$name.try_into().unwrap()).event().open_or_create().unwrap();
        (node, ps, ev)
    }};
}
pub fn iox_tx(name: &str) -> IoxTx {
    let (node, ps, ev) = iox_services!(name);
    let p = ps.publisher_builder().initial_max_slice_len(SLOT).create().unwrap();
    while ps.dynamic_config().number_of_subscribers() == 0 || ev.dynamic_config().number_of_listeners() == 0 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    p.update_connections().unwrap();
    IoxTx { p, n: ev.notifier_builder().create().unwrap(), buf: Vec::new(), _node: node }
}
pub fn iox_rx(name: &str) -> IoxRx {
    let (node, ps, ev) = iox_services!(name);
    IoxRx { s: ps.subscriber_builder().create().unwrap(), l: ev.listener_builder().create().unwrap(), _node: node }
}
impl Tx for IoxTx {
    fn send(&mut self, e: &Event) {
        self.buf.clear();
        e.encode(&mut self.buf).unwrap();
        let s = self.p.loan_slice_uninit(self.buf.len()).unwrap();
        s.write_from_slice(&self.buf).send().unwrap();
        self.n.notify().unwrap();
    }
}
impl Rx for IoxRx {
    fn recv(&mut self) -> Event {
        loop {
            if let Some(s) = self.s.receive().unwrap() {
                return Event::decode(s.payload()).unwrap();
            }
            self.l.blocking_wait(|_| {}).unwrap();
        }
    }
}

// ---- Channel in one process: the event moves, nothing is encoded ----
impl Tx for crossbeam_channel::Sender<Event> {
    fn send(&mut self, e: &Event) { crossbeam_channel::Sender::send(self, e.clone()).unwrap() }
}
impl Rx for crossbeam_channel::Receiver<Event> {
    fn recv(&mut self) -> Event { crossbeam_channel::Receiver::recv(self).unwrap() }
}

/// A link named in arguments, e.g. `sock:5`, `ring:5:6:futex:0`, `iox:name`.
pub fn tx(s: &str) -> Box<dyn Tx> {
    let f: Vec<&str> = s.split(':').collect();
    match f[0] {
        "sock" => Box::new(SockTx::new(f[1].parse().unwrap())),
        "ring" => Box::new(ring(&f)),
        "iox" => Box::new(iox_tx(f[1])),
        x => panic!("link {x}"),
    }
}
pub fn rx(s: &str) -> Box<dyn Rx> {
    let f: Vec<&str> = s.split(':').collect();
    match f[0] {
        "sock" => Box::new(SockRx::new(f[1].parse().unwrap())),
        "ring" => Box::new(ring(&f)),
        "iox" => Box::new(iox_rx(f[1])),
        x => panic!("link {x}"),
    }
}
fn ring(f: &[&str]) -> Ring {
    let w = if f[3] == "futex" { Wake::Futex } else { Wake::Eventfd };
    Ring::new(f[1].parse().unwrap(), f[2].parse().unwrap(), w, f[4].parse().unwrap())
}

/// Make one link in the launcher: (sender end, receiver end, descriptors to close after spawn).
pub fn make(kind: &str) -> (String, String, Vec<RawFd>) {
    match kind {
        "sock" => {
            let (a, b) = socketpair();
            (format!("sock:{a}"), format!("sock:{b}"), vec![a, b])
        }
        "ring-futex" | "ring-eventfd" | "ring-spin50" | "ring-spinall" => {
            let (m, e) = (memfd(RING_BYTES), eventfd());
            let w = if kind == "ring-eventfd" { "eventfd" } else { "futex" };
            let spin = match kind { "ring-spin50" => 50_000, "ring-spinall" => u64::MAX / 4, _ => 0 };
            let s = format!("ring:{m}:{e}:{w}:{spin}");
            (s.clone(), s, vec![m, e])
        }
        "iox" => {
            let s = format!("iox:fp-{}-{}", std::process::id(), now());
            (s.clone(), s, vec![])
        }
        k => panic!("kind {k}"),
    }
}
