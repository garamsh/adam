//! Clock, statistics, futex, memfd and process helpers shared by every benchmark.
use std::os::fd::RawFd;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicU32;

/// CLOCK_MONOTONIC in ns: one clock for every process on the host, read through the vDSO.
pub fn now() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

pub fn sleep_until(ns: u64) {
    let t = libc::timespec { tv_sec: (ns / 1_000_000_000) as i64, tv_nsec: (ns % 1_000_000_000) as i64 };
    unsafe { libc::clock_nanosleep(libc::CLOCK_MONOTONIC, libc::TIMER_ABSTIME, &t, std::ptr::null_mut()) };
}

pub fn spin_ns(ns: u64) {
    let end = now() + ns;
    while now() < end {
        std::hint::spin_loop();
    }
}

/// p50, p99, p99.9 and max in microseconds.
pub fn stats(v: &mut [i64]) -> serde_json::Value {
    if v.is_empty() {
        return serde_json::Value::Null;
    }
    v.sort_unstable();
    let q = |p: f64| v[((v.len() as f64 * p).ceil() as usize).clamp(1, v.len()) - 1] as f64 / 1000.0;
    serde_json::json!({"n": v.len(), "p50": q(0.5), "p99": q(0.99), "p999": q(0.999), "max": q(1.0)})
}

pub fn futex_wait(a: &AtomicU32, v: u32) {
    // Shared futex (no PRIVATE flag): the word is in memory mapped by two processes.
    unsafe { libc::syscall(libc::SYS_futex, a.as_ptr(), libc::FUTEX_WAIT, v, std::ptr::null::<libc::timespec>()) };
}
pub fn futex_wake(a: &AtomicU32) {
    unsafe { libc::syscall(libc::SYS_futex, a.as_ptr(), libc::FUTEX_WAKE, i32::MAX) };
}

/// Descriptors are made without CLOEXEC so the role processes inherit them by number.
pub fn memfd(size: usize) -> RawFd {
    let fd = unsafe { libc::memfd_create(c"fastpath".as_ptr(), libc::MFD_ALLOW_SEALING) };
    assert!(fd >= 0);
    assert_eq!(unsafe { libc::ftruncate(fd, size as i64) }, 0);
    unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, libc::F_SEAL_SHRINK | libc::F_SEAL_GROW) };
    fd
}
pub fn map(fd: RawFd, size: usize, write: bool) -> *mut u8 {
    let prot = libc::PROT_READ | if write { libc::PROT_WRITE } else { 0 };
    let p = unsafe { libc::mmap(std::ptr::null_mut(), size, prot, libc::MAP_SHARED | libc::MAP_POPULATE, fd, 0) };
    assert!(p != libc::MAP_FAILED, "mmap: {}", std::io::Error::last_os_error());
    p as *mut u8
}
pub fn eventfd() -> RawFd {
    unsafe { libc::eventfd(0, 0) }
}
pub fn socketpair() -> (RawFd, RawFd) {
    let mut f = [0; 2];
    assert_eq!(unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, f.as_mut_ptr()) }, 0);
    (f[0], f[1])
}
pub fn close(fd: RawFd) {
    unsafe { libc::close(fd) };
}
pub fn set_nonblock(fd: RawFd) {
    unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
}

/// Optional shorter EEVDF slice for this thread and its children (needs no privilege).
pub fn apply_slice() {
    let Ok(us) = std::env::var("FP_SLICE_US") else { return };
    #[repr(C)]
    struct Attr { size: u32, policy: u32, flags: u64, nice: i32, prio: u32, runtime: u64, deadline: u64, period: u64 }
    let a = Attr { size: 48, policy: 0, flags: 0, nice: 0, prio: 0, runtime: us.parse::<u64>().unwrap() * 1000, deadline: 0, period: 0 };
    let r = unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &a, 0) };
    assert_eq!(r, 0, "sched_setattr: {}", std::io::Error::last_os_error());
}

/// A role must not outlive its launcher, or a failed run would leave the others waiting.
pub fn die_with_parent(c: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe { c.pre_exec(|| { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL); Ok(()) }) };
}

pub fn role(args: &[String]) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(args).stdout(Stdio::piped());
    die_with_parent(&mut c);
    c
}

macro_rules! args { ($($x:expr),* $(,)?) => { vec![$($x.to_string()),*] } }

/// 12 busy threads (one per CPU), each walking 1 MiB, as "other CPU load".
pub fn burn(nice: i32) {
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, nice) };
    let hs: Vec<_> = (0..12)
        .map(|_| {
            std::thread::spawn(|| {
                let mut v = vec![1u64; 1 << 17];
                loop {
                    for x in v.iter_mut() {
                        *x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                    }
                    std::hint::black_box(&v);
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
}

pub struct Meter {
    wall: u64,
    cpu: (f64, f64, i64),
    stat: (u64, u64),
    burner: Option<Child>,
}
fn children_usage() -> (f64, f64, i64) {
    let mut r: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut r) };
    let s = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    (s(r.ru_utime), s(r.ru_stime), r.ru_nvcsw)
}
fn host_stat() -> (u64, u64) {
    let s = std::fs::read_to_string("/proc/stat").unwrap();
    let v: Vec<u64> = s.lines().next().unwrap().split_whitespace().skip(1).map(|x| x.parse().unwrap()).collect();
    (v[..8].iter().sum::<u64>() - v[3] - v[4], v[..8].iter().sum())
}
impl Meter {
    pub fn start(load: bool) -> Meter {
        // FP_BURN_NICE=19 stands for a deployment that gives the fast path a higher CPU weight.
        let nice: i32 = std::env::var("FP_BURN_NICE").map_or(0, |v| v.parse().unwrap());
        let burner = load.then(|| role(&args!["burn", nice]).spawn().unwrap());
        if load {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        Meter { wall: now(), cpu: children_usage(), stat: host_stat(), burner }
    }
    /// Call after the role processes were waited for. Busy cores of ours and of the rest of the PC.
    pub fn stop(mut self, out: &mut serde_json::Value) {
        let wall = (now() - self.wall) as f64 / 1e9;
        let c = children_usage();
        let h = host_stat();
        let (u, s) = (c.0 - self.cpu.0, c.1 - self.cpu.1);
        let host = 12.0 * (h.0 - self.stat.0) as f64 / (h.1 - self.stat.1) as f64;
        out["cores_user"] = (u / wall).into();
        out["cores_sys"] = (s / wall).into();
        out["cpu_s"] = (u + s).into();
        out["ctxsw"] = (c.2 - self.cpu.2).into();
        out["other_cores"] = (host - (u + s) / wall).into();
        out["load"] = self.burner.is_some().into();
        if let Some(b) = self.burner.as_mut() {
            b.kill().unwrap();
            b.wait().unwrap();
        }
    }
}

/// Wait for every role; the JSON object that a role printed on stdout is merged into the result.
pub fn finish(children: Vec<Child>, out: &mut serde_json::Value) {
    for c in children {
        let o = c.wait_with_output().unwrap();
        assert!(o.status.success(), "a role failed: {}", o.status);
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            if let Ok(serde_json::Value::Object(m)) = serde_json::from_str(l) {
                for (k, v) in m {
                    out[k] = v;
                }
            }
        }
    }
}
