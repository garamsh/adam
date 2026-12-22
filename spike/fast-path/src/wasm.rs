//! Question 8: one call into a wasmtime component per event.
use crate::common::*;
use crate::pb::Event;
use prost::Message;
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

wasmtime::component::bindgen!({ path: "guest/wit", world: "plugin" });
struct H { ctx: WasiCtx, table: ResourceTable }
impl WasiView for H {
    fn ctx(&mut self) -> WasiCtxView<'_> { WasiCtxView { ctx: &mut self.ctx, table: &mut self.table } }
}

pub fn run(path: &str, load: bool) {
    let mut cfg = Config::new();
    cfg.epoch_interruption(true); // so a stuck plugin can be stopped
    let engine = Engine::new(&cfg).unwrap();
    let t = now();
    let comp = Component::from_file(&engine, path).unwrap();
    let compile_ms = (now() - t) as f64 / 1e6;
    let mut linker = Linker::<H>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).unwrap();
    let make = || {
        let mut s = Store::new(&engine, H { ctx: WasiCtx::builder().build(), table: ResourceTable::new() });
        s.set_epoch_deadline(1);
        let p = Plugin::instantiate(&mut s, &comp, &linker).unwrap();
        (s, p)
    };
    let mut inst: Vec<i64> = (0..200).map(|_| { let t = now(); let x = make(); let d = now() - t; drop(x); d as i64 }).collect();
    let (mut s, p) = make();
    let m = Meter::start(load);
    let mut out = serde_json::json!({"bench": "wasm", "kind": "call", "compile_ms": compile_ms, "instantiate": stats(&mut inst)});
    for size in [200, 4096, 1920 * 1080 * 4] {
        let ev = Event { seq: 1, t0: 1, payload: vec![7; size], ..Default::default() };
        let (n, pace) = if size > 100_000 { (400, 0) } else { (40_000, 100_000) };
        // Paced at 10,000/s so that the call is measured with warm but not pinned caches.
        let mut v = Vec::with_capacity(n);
        let start = now();
        for i in 0..n {
            if pace > 0 { sleep_until(start + i as u64 * pace); }
            let t = now();
            let b = ev.encode_to_vec();
            let r = p.call_handle(&mut s, &b).unwrap();
            if size < 100_000 { std::hint::black_box(Event::decode(&r[..]).unwrap()); }
            v.push((now() - t) as i64);
        }
        out[format!("call_{size}")] = stats(&mut v[n / 5..]);
    }
    // A plugin that never returns: raise the epoch and time how long until the call traps.
    let mut kill = Vec::new();
    for _ in 0..50 {
        let (mut s, p) = make();
        let (e, at) = (engine.clone(), std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)));
        let a = at.clone();
        let h = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(2)); a.store(now(), std::sync::atomic::Ordering::SeqCst); e.increment_epoch(); });
        assert!(p.call_spin(&mut s).is_err());
        kill.push((now() - at.load(std::sync::atomic::Ordering::SeqCst)) as i64);
        h.join().unwrap();
    }
    out["interrupt"] = stats(&mut kill);
    m.stop(&mut out);
    println!("{out}");
}
