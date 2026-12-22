//! Throwaway benchmark for the fast path. `fastpath <bench> ...` launches the role processes
//! (this same binary with a role name) and prints one JSON line per run.
#[macro_use]
mod common;
mod frames;
mod links;
mod looper;
mod queues;
mod wasm;
pub mod pb { tonic::include_proto!("fastpath"); }

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let s = |i: usize| a.get(i).unwrap_or_else(|| panic!("argument {i}")).as_str();
    let n = |i: usize| s(i).parse::<u64>().unwrap();
    let plan = |i: usize| looper::Plan { size: n(i) as usize, rate: n(i + 1), n: n(i + 2), warm: n(i + 3) };
    if a.is_empty() { panic!("see run.sh"); }
    if !matches!(s(0), "burn" | "loop" | "frame" | "stop" | "stream") { common::apply_slice(); }
    match s(0) {
        "burn" => common::burn(n(1) as i32),
        // loop <kind> <size> <rate> <seconds or saturation events> <load 0|1> <rec> <dir>
        "loop" => {
            let (rate, len) = (n(3), n(4));
            // Warm-up, discarded: the first second when paced, the first fifth at saturation.
            let (total, warm) = if rate > 0 { (rate * (len + 1), rate) } else { (len, len / 5) };
            let p = looper::Plan { size: n(2) as usize, rate, n: total, warm };
            println!("{}", looper::launch(s(1), p, n(5) == 1, s(6), s(7)));
        }
        "inproc" => looper::inproc(plan(1), s(5) == "true"),
        "input" => looper::input(plan(1), &mut *links::tx(s(5))),
        "output" => looper::output(plan(1), &mut *links::rx(s(5))),
        "brain" => {
            // Receiver first: iceoryx2 senders wait for their receiver.
            let mut rx = links::rx(s(5));
            looper::brain(&mut *rx, &mut *links::tx(s(6)), looper::Rec::new(s(7), s(8)))
        }
        "core" => {
            let (a1, b1, a2, b2) = (s(5).to_owned(), s(6).to_owned(), s(7).to_owned(), s(8).to_owned());
            let h = std::thread::spawn(move || { let mut rx = links::rx(&a1); looper::relay(&mut *rx, &mut *links::tx(&b1)) });
            let mut rx = links::rx(&a2);
            looper::relay(&mut *rx, &mut *links::tx(&b2));
            h.join().unwrap();
        }
        "brain-tokio" => looper::tokio_brain(n(5) as i32, n(6) as i32),
        "output-tokio" => looper::tokio_output(plan(1), n(5) as i32),
        "grpc-brain" => looper::grpc_brain(s(5)),
        "grpc-input" => looper::grpc_input(plan(1), s(5).into()),
        "grpc-output" => looper::grpc_output(plan(1), s(5).into()),
        // frame <mode> <fps> <seconds> <slow reader ms> <load>
        "frame" => println!("{}", frames::launch(s(1), n(2), n(3), n(4), n(5) == 1)),
        "frame-writer" => frames::writer(s(1), n(2), n(3), n(4) as i32, n(5) as i32, n(6) as i32),
        "frame-reader" => frames::reader(s(1), n(2), n(3), n(4), n(5) as i32, n(6) as i32, n(7) as i32),
        // crash <refcount 0|1>
        "crash" => println!("{}", frames::crash(n(1) == 1)),
        "frame-crasher" => frames::crasher(s(1) == "true", n(2) as i32, n(3) as i32),
        // stop <mode> <execution us> <stops> <load>
        "stop" => println!("{}", queues::stop(s(1), n(2), n(3), n(4) == 1)),
        "stop-brain" => queues::stop_brain(s(1), n(2), n(3) as i32, n(4) as i32, n(5) as i32),
        "stop-output" => queues::stop_output(s(1), n(2), n(3) as i32, n(4) as i32, n(5) as i32),
        // stream <cancel 0|1> <gap us> <play us> <cuts> <load>
        "stream" => println!("{}", queues::stream(n(1) == 1, n(2), n(3), n(4), n(5) == 1)),
        "stream-input" => queues::stream_input(n(1), n(2) as i32),
        "stream-brain" => queues::stream_brain(s(1) == "true", n(2), n(3) as i32, n(4) as i32, n(5) as i32),
        "stream-output" => queues::stream_output(n(1), n(2), n(3) as i32, n(4) as i32),
        // wasm <component> <load>
        "wasm" => wasm::run(s(1), n(2) == 1),
        x => panic!("unknown {x}"),
    }
}
