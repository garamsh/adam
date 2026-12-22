//! Questions 1, 2 and 6: input plugin -> brain -> output plugin over every transport.
//! t0 is taken just before the input is sent, t1 after the brain decoded it, t2 before the
//! action is sent, t3 after the output plugin decoded it.
use crate::common::*;
use crate::links::{self, Rx, Tx};
use crate::pb::{self, Event};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone, Copy)]
pub struct Plan { pub size: usize, pub rate: u64, pub n: u64, pub warm: u64 }

/// The input plugin: `rate` events per second on an absolute schedule, 0 for as fast as accepted.
pub fn input(p: Plan, tx: &mut dyn Tx) {
    let payload = vec![7u8; p.size];
    let start = now() + 1_000_000;
    for seq in 0..p.n {
        if p.rate > 0 {
            sleep_until(start + seq * 1_000_000_000 / p.rate);
        }
        tx.send(&Event { seq, t0: now(), payload: payload.clone(), ..Default::default() });
    }
    tx.send(&Event { seq: p.n, kind: 1, ..Default::default() });
}

fn answer(mut e: Event) -> Event {
    e.t2 = now();
    e
}

pub struct Out { p: Plan, seg: [Vec<i64>; 3], first: u64, last: u64, next: u64 }
impl Out {
    pub fn new(p: Plan) -> Self {
        let v = || Vec::with_capacity(p.n as usize);
        Out { p, seg: [v(), v(), v()], first: 0, last: 0, next: 0 }
    }
    /// Returns false at the end mark.
    pub fn take(&mut self, e: Event) -> bool {
        let t3 = now();
        assert_eq!(e.seq, self.next, "lost or reordered");
        self.next += 1;
        if e.kind == 1 { return false; }
        if e.seq == self.p.warm { self.first = t3; }
        if e.seq >= self.p.warm {
            self.last = t3;
            self.seg[0].push(e.t1 as i64 - e.t0 as i64);
            self.seg[1].push(t3 as i64 - e.t2 as i64);
            self.seg[2].push(t3 as i64 - e.t0 as i64);
        }
        true
    }
    pub fn print(mut self) {
        let n = self.seg[2].len() as f64;
        let eps = n / ((self.last - self.first) as f64 / 1e9);
        println!("{}", serde_json::json!({"in_brain": stats(&mut self.seg[0]), "brain_out": stats(&mut self.seg[1]), "loop": stats(&mut self.seg[2]), "eps": eps}));
    }
}

/// Recording beside or inside the path (question 6).
pub enum Rec { None, Side(crossbeam_channel::Sender<Event>, std::thread::JoinHandle<u64>, u64), Inline(std::fs::File, bool, Vec<u8>) }
impl Rec {
    pub fn new(mode: &str, path: &str) -> Rec {
        match mode {
            "none" => Rec::None,
            "side" => {
                let mut f = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path).unwrap());
                let (tx, rx) = crossbeam_channel::bounded::<Event>(65536);
                let h = std::thread::spawn(move || {
                    use std::io::Write;
                    let (mut b, mut n, mut sync) = (Vec::new(), 0u64, now());
                    for e in rx {
                        links::frame(&e, &mut b);
                        f.write_all(&b).unwrap();
                        n += b.len() as u64;
                        if now() - sync > 100_000_000 {
                            f.flush().unwrap();
                            f.get_ref().sync_data().unwrap();
                            sync = now();
                        }
                    }
                    f.flush().unwrap();
                    f.get_ref().sync_data().unwrap();
                    n
                });
                Rec::Side(tx, h, 0)
            }
            m => Rec::Inline(std::fs::File::create(path).unwrap(), m == "inline-sync", Vec::new()),
        }
    }
    fn put(&mut self, e: &Event) {
        use std::io::Write;
        match self {
            Rec::None => {}
            Rec::Side(tx, _, dropped) => *dropped += tx.try_send(e.clone()).is_err() as u64,
            Rec::Inline(f, sync, b) => {
                links::frame(e, b);
                f.write_all(b).unwrap();
                if *sync { f.sync_data().unwrap(); }
            }
        }
    }
    fn end(self) {
        if let Rec::Side(tx, h, dropped) = self {
            drop(tx);
            println!("{}", serde_json::json!({"rec_bytes": h.join().unwrap(), "rec_dropped": dropped}));
        }
    }
}

pub fn brain(rx: &mut dyn Rx, tx: &mut dyn Tx, mut rec: Rec) {
    loop {
        let mut e = rx.recv();
        e.t1 = now();
        rec.put(&e);
        let e = answer(e);
        tx.send(&e);
        rec.put(&e);
        if e.kind == 1 { break; }
    }
    rec.end();
}
pub fn relay(rx: &mut dyn Rx, tx: &mut dyn Tx) {
    loop {
        let e = rx.recv();
        tx.send(&e);
        if e.kind == 1 { return; }
    }
}
pub fn output(p: Plan, rx: &mut dyn Rx) {
    let mut o = Out::new(p);
    while o.take(rx.recv()) {}
    o.print();
}

// ---- everything in one process ----
pub fn inproc(p: Plan, tokio_chan: bool) {
    if !tokio_chan {
        let (mut a, mut b) = crossbeam_channel::bounded::<Event>(1024);
        let (mut c, mut d) = crossbeam_channel::bounded::<Event>(1024);
        std::thread::spawn(move || input(p, &mut a));
        std::thread::spawn(move || brain(&mut b, &mut c, Rec::None));
        return output(p, &mut d);
    }
    struct B(tokio::sync::mpsc::Sender<Event>);
    impl Tx for B { fn send(&mut self, e: &Event) { self.0.blocking_send(e.clone()).unwrap() } }
    let (a, mut b) = tokio::sync::mpsc::channel::<Event>(1024);
    let (c, mut d) = tokio::sync::mpsc::channel::<Event>(1024);
    std::thread::spawn(move || input(p, &mut B(a)));
    rt(4).block_on(async move {
        tokio::spawn(async move {
            while let Some(mut e) = b.recv().await {
                e.t1 = now();
                c.send(answer(e)).await.unwrap();
            }
        });
        tokio::spawn(async move {
            let mut o = Out::new(p);
            while o.take(d.recv().await.unwrap()) {}
            o.print();
        }).await.unwrap();
    });
}

pub fn rt(workers: usize) -> tokio::runtime::Runtime {
    if workers == 1 {
        return tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    }
    tokio::runtime::Builder::new_multi_thread().worker_threads(workers).enable_all().build().unwrap()
}

// ---- the socket through tokio ----
async fn aread(s: &mut (impl AsyncReadExt + Unpin), b: &mut Vec<u8>) -> Event {
    let l = s.read_u32_le().await.unwrap() as usize;
    b.resize(l, 0);
    s.read_exact(b).await.unwrap();
    prost::Message::decode(&b[..]).unwrap()
}
fn asock(fd: i32) -> tokio::net::UnixStream {
    let s = links::sock(fd);
    s.set_nonblocking(true).unwrap();
    tokio::net::UnixStream::from_std(s).unwrap()
}
pub fn tokio_brain(rx: i32, tx: i32) {
    rt(4).block_on(async move {
        tokio::spawn(async move {
            let (mut r, mut w) = (tokio::io::BufReader::with_capacity(65536, asock(rx)), asock(tx));
            let (mut b, mut o) = (Vec::new(), Vec::new());
            loop {
                let mut e = aread(&mut r, &mut b).await;
                e.t1 = now();
                let e = answer(e);
                links::frame(&e, &mut o);
                w.write_all(&o).await.unwrap();
                if e.kind == 1 { break; }
            }
        }).await.unwrap();
    });
}
pub fn tokio_output(p: Plan, rx: i32) {
    rt(1).block_on(async move {
        let mut r = tokio::io::BufReader::with_capacity(65536, asock(rx));
        let (mut o, mut b) = (Out::new(p), Vec::new());
        while o.take(aread(&mut r, &mut b).await) {}
        o.print();
    });
}

// ---- gRPC over a Unix socket; the brain is the server ----
struct BrainSvc { act_tx: tokio::sync::mpsc::Sender<Result<Event, tonic::Status>>, act_rx: std::sync::Mutex<Option<tokio::sync::mpsc::Receiver<Result<Event, tonic::Status>>>>, done: std::sync::Arc<tokio::sync::Notify> }
#[tonic::async_trait]
impl pb::brain_server::Brain for BrainSvc {
    async fn inputs(&self, r: tonic::Request<tonic::Streaming<Event>>) -> Result<tonic::Response<pb::Empty>, tonic::Status> {
        let mut s = r.into_inner();
        while let Some(mut e) = s.message().await? {
            e.t1 = now();
            let _ = self.act_tx.send(Ok(answer(e))).await;
        }
        Ok(tonic::Response::new(pb::Empty {}))
    }
    type ActionsStream = tokio_stream::wrappers::ReceiverStream<Result<Event, tonic::Status>>;
    async fn actions(&self, _: tonic::Request<pb::Empty>) -> Result<tonic::Response<Self::ActionsStream>, tonic::Status> {
        self.done.notify_one();
        Ok(tonic::Response::new(tokio_stream::wrappers::ReceiverStream::new(self.act_rx.lock().unwrap().take().unwrap())))
    }
}
/// Serves until the launcher kills it, which it does once the output role has ended.
pub fn grpc_brain(path: &str) {
    rt(4).block_on(async {
        let l = tokio::net::UnixListener::bind(path).unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(1024);
        let svc = BrainSvc { act_tx: tx, act_rx: Some(rx).into(), done: Default::default() };
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        tonic::transport::Server::builder()
            .add_service(pb::brain_server::BrainServer::new(svc))
            .serve_with_incoming_shutdown(tokio_stream::wrappers::UnixListenerStream::new(l), async move { term.recv().await; })
            .await.unwrap();
    });
}
async fn grpc_client(path: String) -> pb::brain_client::BrainClient<tonic::transport::Channel> {
    let ch = tonic::transport::Endpoint::try_from("http://[::]:1").unwrap()
        .connect_with_connector(tower::service_fn(move |_: tonic::transport::Uri| {
            let p = path.clone();
            async move { Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(tokio::net::UnixStream::connect(p).await?)) }
        })).await.unwrap();
    pb::brain_client::BrainClient::new(ch)
}
/// Paced with a timerfd: tokio's own timer has a 1 ms grain.
pub fn grpc_input(p: Plan, path: String) {
    rt(1).block_on(async move {
        let mut c = grpc_client(path).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (tx, rx) = tokio::sync::mpsc::channel::<Event>(1024);
        tokio::task::LocalSet::new().run_until(async move {
            tokio::task::spawn_local(async move {
                let fd = unsafe { OwnedFd::from_raw_fd(libc::timerfd_create(libc::CLOCK_MONOTONIC, libc::TFD_NONBLOCK)) };
                let fd = unsafe { tokio::io::unix::AsyncFd::register(fd) }.unwrap();
                let start = now() + 1_000_000;
                let payload = vec![7u8; p.size];
                for seq in 0..p.n {
                    if p.rate > 0 {
                        let at = start + seq * 1_000_000_000 / p.rate;
                        if at > now() {
                            let z = libc::timespec { tv_sec: 0, tv_nsec: 0 };
                            let it = libc::itimerspec { it_interval: z, it_value: libc::timespec { tv_sec: (at / 1_000_000_000) as i64, tv_nsec: (at % 1_000_000_000) as i64 } };
                            unsafe { libc::timerfd_settime(fd.as_raw_fd(), libc::TFD_TIMER_ABSTIME, &it, std::ptr::null_mut()) };
                            fd.readable().await.unwrap().clear_ready();
                            let mut v = 0u64;
                            unsafe { libc::read(fd.as_raw_fd(), &mut v as *mut _ as *mut _, 8) };
                        }
                    }
                    tx.send(Event { seq, t0: now(), payload: payload.clone(), ..Default::default() }).await.unwrap();
                }
                tx.send(Event { seq: p.n, kind: 1, ..Default::default() }).await.unwrap();
            });
            c.inputs(tokio_stream::wrappers::ReceiverStream::new(rx)).await.unwrap();
        }).await;
    });
}
pub fn grpc_output(p: Plan, path: String) {
    rt(1).block_on(async move {
        let mut s = grpc_client(path).await.actions(pb::Empty {}).await.unwrap().into_inner();
        let mut o = Out::new(p);
        while o.take(s.message().await.unwrap().unwrap()) {}
        o.print();
    });
}

/// Launch one run and print one result line.
/// kinds: chan tokio-chan sock sock-tokio sock-go grpc grpc-go ring-* iox, and `<link>-hub`:
/// the brain is a plugin too, so each direction passes the core process.
pub fn launch(kind: &str, p: Plan, load: bool, rec: &str, dir: &str) -> serde_json::Value {
    let mut out = serde_json::json!({"bench": "loop", "kind": kind, "size": p.size, "rate": p.rate, "rec": rec});
    let plan = args![p.size, p.rate, p.n, p.warm];
    let r = |name: &str, a: &[String]| role(&[args![name], plan.clone(), a.to_vec()].concat()).spawn().unwrap();
    let go = |a: &[String]| {
        let exe = std::env::var("FP_GO").unwrap_or("go/go-plugin".into());
        let mut c = std::process::Command::new(exe);
        die_with_parent(&mut c);
        c.args([a.to_vec(), plan.clone()].concat()).stdout(std::process::Stdio::piped()).spawn().unwrap()
    };
    let m = Meter::start(load);
    let recf = format!("{dir}/rec-{}", now());
    let (base, hub) = kind.strip_suffix("-hub").map_or((kind, false), |b| (b, true));
    match base {
        "chan" | "tokio-chan" => finish(vec![r("inproc", &args![base == "tokio-chan"])], &mut out),
        "grpc" | "grpc-go" => {
            let path = format!("{dir}/g{}.sock", now() % 1_000_000_000);
            let mut b = r("grpc-brain", &args![path]);
            while !std::path::Path::new(&path).exists() { std::thread::sleep(Duration::from_millis(2)); }
            std::thread::sleep(Duration::from_millis(20));
            let (i, o) = if base == "grpc" {
                (r("grpc-input", &args![path]), r("grpc-output", &args![path]))
            } else {
                (go(&args!["grpc-input", path]), go(&args!["grpc-output", path]))
            };
            finish(vec![o, i], &mut out);
            unsafe { libc::kill(b.id() as i32, libc::SIGTERM) };
            b.wait().unwrap();
            std::fs::remove_file(path).unwrap();
        }
        "sock-tokio" | "sock-go" => {
            let ((a, b), (c, d)) = (socketpair(), socketpair());
            let kids = if base == "sock-tokio" {
                vec![r("output-tokio", &args![d]), r("brain-tokio", &args![b, c]), r("input", &args![format!("sock:{a}")])]
            } else {
                vec![go(&args!["sock-output", d]), r("brain", &args![format!("sock:{b}"), format!("sock:{c}"), "none", "-"]), go(&args!["sock-input", a])]
            };
            [a, b, c, d].into_iter().for_each(close);
            finish(kids, &mut out);
        }
        _ => {
            let l: Vec<_> = (0..if hub { 4 } else { 2 }).map(|_| links::make(base)).collect();
            let last = l.len() - 1;
            let mut kids = vec![r("output", &args![l[last].1])];
            if hub {
                kids.push(r("core", &args![l[0].1, l[1].0, l[2].1, l[3].0]));
                kids.push(r("brain", &args![l[1].1, l[2].0, rec, recf]));
            } else {
                kids.push(r("brain", &args![l[0].1, l[1].0, rec, recf]));
            }
            kids.push(r("input", &args![l[0].0]));
            l.iter().flat_map(|x| &x.2).for_each(|&f| close(f));
            finish(kids, &mut out);
            let _ = std::fs::remove_file(&recf);
        }
    }
    m.stop(&mut out);
    out
}
