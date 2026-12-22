# Fast-path spike

Throwaway benchmark: which process and transport structure makes input → brain → output fast.
The brain is empty; it answers each input with one action at once. It is not product code.

Needs Linux, Rust, Go and the `wasm32-wasip2` target. No root. `/dev/udmabuf` must be open to the user for the `dmabuf` way.

```sh
rustup target add wasm32-wasip2
(cd guest && cargo build --release --target wasm32-wasip2)
(cd go && go build -o go-plugin .)
cargo build --release
mkdir -p scratch
bash smoke.sh scratch                                             # does each bench work? not a measurement
until python3 run.py results/2026-12-22-partial.jsonl scratch 60; do sleep 1; done   # resume the plan
python3 tables.py results/2026-12-22-partial.jsonl
```

Name a new results file to start from nothing. `run.py` does one bounded chunk per call and exits 3 while runs are left.
It keeps an idle run only if the rest of the PC used at most 3 of its 12 cores (2 until 17:55 on the first day).

- Clock: `CLOCK_MONOTONIC` in every process (Go: `runtime.nanotime`).
- Warm-up, discarded: the first second when paced, the first fifth of the events at saturation, the first second of frames.
- "busy": 12 threads, one per CPU, that never sleep, at the same priority.
- `t0` is taken just before the send, after the timer woke the input, so timer lateness is not counted. Encoding and decoding are.
- `results/2026-12-22-partial.jsonl`: about half of the plan. `results/2026-12-22-smoke.jsonl`: one second per bench, six at a time; evidence of behaviour (torn frames, crashes), not of speed.
