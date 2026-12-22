#!/usr/bin/env python3
"""Runs the measurement plan, one bounded chunk per call, and resumes from the results file.

run.py <results.jsonl> <scratch dir> [seconds per chunk]     exit 0 = plan done, 3 = more to do

A run without extra load counts only if the rest of the PC used at most QUIET cores during it;
otherwise it is stored as rejected and tried again. Repetitions are spread over time: the
whole plan runs once before the second round starts.
"""
import collections, json, os, subprocess, sys, time

QUIET, REPS = 3.0, 3
res, scratch = sys.argv[1:3]
budget = float(sys.argv[3]) if len(sys.argv) > 3 else 60
exe = "target/release/fastpath"

def plan():
    L = ["chan", "tokio-chan", "sock", "sock-tokio", "sock-go", "grpc", "grpc-go",
         "ring-futex", "ring-eventfd", "ring-spin50", "iox"]
    loop = lambda k, size, rate, n, load, rec="none": ["loop", k, size, rate, n, load, rec, scratch]
    for load in (0, 1):
        for size in (200,) if load else (200, 4096):
            for k in L:
                yield loop(k, size, 2000, 5, load), {}
                # Long enough for a second or more; the first day's runs were 3 to 30 times shorter.
                n = 10_000_000 if k in ("chan", "tokio-chan") or k[:4] in ("ring", "iox") else 5_000_000
                yield loop(k, size, 0, n // (4 if load else 1), load), {}
        for k in ("sock-hub", "ring-futex-hub", "ring-spinall"):
            yield loop(k, 200, 2000, 5, load), {}
        for k in ("sock", "ring-futex"):
            for rec in ("side", "inline"):
                yield loop(k, 200, 2000, 5, load, rec), {}
        # Two fdatasync calls per event cannot keep up with 2,000/s.
        yield loop("sock", 200, 60, 10, load, "inline-sync"), {}
        for k in ("copy", "shm-copy", "shm-ref", "shm-ref-sock", "dmabuf", "perframe"):
            for fps in (60,) if load else (30, 60):
                yield ["frame", k, fps, 7, 0, load], {}
        for k in ("fifo", "socket", "shm", "drain", "credit"):
            yield ["stop", k, 100, 30 if k == "fifo" else 300, load], {}
        for cancel in (0, 1):
            for gap, play in ((1000, 0), (100, 1000)):
                yield ["stream", cancel, gap, play, 100, load], {}
        yield ["wasm", "guest/target/wasm32-wasip2/release/guest.wasm", load], {}
    for k in ("chan", "sock", "sock-tokio", "ring-futex", "ring-eventfd", "ring-spin50", "grpc", "iox"):
        yield loop(k, 200, 60, 10, 0), {}
    for k in ("sock", "ring-futex", "sock-tokio"):
        yield loop(k, 200, 2000, 5, 1), {"FP_SLICE_US": "100"}
        yield loop(k, 200, 2000, 5, 1), {"FP_BURN_NICE": "19"}
    for k in ("copy", "shm-copy", "shm-ref", "shm-ref-sock", "dmabuf", "perframe", "nohold"):
        yield ["frame", k, 60, 7, 50, 0], {}
    for r in (0, 1):
        yield ["crash", r], {}

def busy():
    v = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    return sum(v) - v[3] - v[4], sum(v)

def others(sec=0.7):
    a = busy(); time.sleep(sec); b = busy()
    return 12 * (b[0] - a[0]) / (b[1] - a[1])

key = lambda cmd, env: " ".join(map(str, (c for c in cmd if c != scratch))) + "".join(f" {k}={v}" for k, v in env.items())
done, failed = collections.Counter(), set()
if os.path.exists(res):
    for l in open(res):
        r = json.loads(l)
        done[r["key"]] += not r["rejected"]
end = time.time() + budget
P = [(key(c, e), c, e) for c, e in plan()]
assert len({p[0] for p in P}) == len(P)
quiet_kind = lambda c: c[0] == "crash" or c[0] == "wasm" and c[2] == 0 or c[0] == "loop" and c[5] == 0 or c[0] in ("frame", "stream") and c[5] == 0 or c[0] == "stop" and c[4] == 0
with open(res, "a") as f:
    while time.time() < end:
        todo = [p for p in P if done[p[0]] < REPS and p[0] not in failed]
        if not todo:
            break
        low = min(done[p[0]] for p in todo)
        quiet = others() <= QUIET
        # Loaded runs do not need a quiet PC, so they fill the time while it is busy.
        pick = [p for p in todo if quiet_kind(p[1]) == quiet]
        if not pick:
            pick = [p for p in todo if not quiet_kind(p[1])]
        if not pick:
            continue
        k, cmd, env = min(pick, key=lambda p: done[p[0]])
        t = time.time()
        try:
            p = subprocess.run([exe, *map(str, cmd)], env={**os.environ, **env}, capture_output=True, text=True, timeout=40)
            error = p.returncode and p.stderr[-2000:]
        except subprocess.TimeoutExpired:
            error = "no end after 40 s"
        if error:
            print(f"FAILED {k}\n{error}", file=sys.stderr)
            failed.add(k) # not again in this chunk
            continue
        r = json.loads(p.stdout.strip().splitlines()[-1])
        r.update(key=k, at=int(t), wall=round(time.time() - t, 2), env=env)
        r["rejected"] = quiet_kind(cmd) and r.get("other_cores", 0) > QUIET
        done[k] += not r["rejected"]
        f.write(json.dumps(r) + "\n"); f.flush()
left = sum(REPS - min(REPS, done[p[0]]) for p in P)
print(f"{left} runs left", file=sys.stderr)
sys.exit(3 if left else 0)
