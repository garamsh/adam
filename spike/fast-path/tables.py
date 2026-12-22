#!/usr/bin/env python3
"""Markdown tables from results.jsonl: median over the repetitions, and for a tail the range."""
import collections, json, statistics as st, sys

G = collections.defaultdict(list)
rej = 0
for l in open(sys.argv[1]):
    r = json.loads(l)
    if r["rejected"]: rej += 1
    else: G[r["key"]].append(r)
def f(x):
    return "-" if x is None else f"{x:.0f}" if abs(x) >= 100 else f"{x:.1f}" if abs(x) >= 10 else f"{x:.2f}"
def vals(rs, a, b=None):
    return [r[a][b] if b else r[a] for r in rs if r.get(a) is not None]
def med(rs, a, b=None):
    v = vals(rs, a, b); return f(st.median(v)) if v else "-"
def rng(rs, a, b):
    v = vals(rs, a, b); return f"{f(st.median(v))} ({f(min(v))}-{f(max(v))})" if v else "-"
def q4(rs, a): return " / ".join(med(rs, a, q) for q in ("p50", "p99", "p999", "max"))
def cores(rs): return f(st.median(r["cores_user"] + r["cores_sys"] for r in rs))
def rows(pred):
    for rs in G.values():
        if pred(rs[0]): yield rs[0], rs
def table(title, head, body):
    print(f"\n### {title}\n\n| {' | '.join(head)} |\n|{'---|' * len(head)}")
    for b in body: print(f"| {' | '.join(map(str, b))} |")
ld = lambda r: "busy" if r.get("load") else "idle"

LH = ["transport", "size", "PC", "reps", "input→brain p50 / p99 / p99.9 / max", "brain→output", "loop", "loop p99 range", "cores"]
def lrow(r, rs, extra=""):
    return [r["kind"] + extra, r["size"], ld(r), len(rs), q4(rs, "in_brain"), q4(rs, "brain_out"), q4(rs, "loop"), rng(rs, "loop", "p99"), cores(rs)]
loop = lambda r: r["bench"] == "loop"
S = lambda it: sorted(it, key=lambda x: (x[0]["size"], x[0]["load"]))
table("Paced at 2,000/s (us)", LH, [lrow(*x) for x in S(rows(lambda r: loop(r) and r["rate"] == 2000 and r["rec"] == "none" and not r["env"]))])
table("Paced at 60/s, idle (us)", LH, [lrow(*x) for x in rows(lambda r: loop(r) and r["rate"] == 60 and r["rec"] == "none")])
ENV = {"FP_SLICE_US": ", 100 us slice", "FP_BURN_NICE": ", load at nice 19"}
table("Two ways to stay fast on a busy PC, 2,000/s (us)", LH, [lrow(*x, ENV[next(iter(x[0]["env"]))]) for x in rows(lambda r: loop(r) and r["env"])])
# The first day's runs had at most 800,000 events and lasted under a second: left out.
table("Saturation", ["transport", "size", "PC", "reps", "events/s (range)", "cores", "CPU us/event"],
      [[r["kind"], r["size"], ld(r), len(rs), f"{med(rs,'eps')} ({f(min(vals(rs,'eps')))}-{f(max(vals(rs,'eps')))})", cores(rs),
        f(st.median(x["cpu_s"] * 1e6 / (x["loop"]["n"] * 1.25) for x in rs))] for r, rs in S(rows(lambda r: loop(r) and r["rate"] == 0 and r["loop"]["n"] >= 1_000_000))])
table("Recording, 200 B (us)", ["transport", "recording", "per second", "PC", "reps", "loop p50 / p99 / p99.9 / max", "loop p99 range", "dropped"],
      [[r["kind"], r["rec"], r["rate"], ld(r), len(rs), q4(rs, "loop"), rng(rs, "loop", "p99"), med(rs, "rec_dropped")]
       for r, rs in sorted(rows(lambda r: loop(r) and (r["rate"] == 2000 or r["rec"] == "inline-sync") and r["size"] == 200 and r["kind"] in ("sock", "ring-futex") and not r["env"]), key=lambda x: (x[0]["load"], x[0]["kind"]))])
table("Frames 1920x1080 BGRA (us)", ["way", "fps", "reader pause ms", "PC", "reps", "arrive p50 / p99 / p99.9 / max", "read all pixels p50", "writer busy p50 / p99 / p99.9 / max", "torn", "skipped", "no slot", "cores"],
      [[r["kind"], r["fps"], r["slow_ms"], ld(r), len(rs), q4(rs, "arrive"), med(rs, "read", "p50"), q4(rs, "publish"), sum(vals(rs, "torn")), sum(vals(rs, "skipped")), sum(vals(rs, "no_slot")), cores(rs)]
       for r, rs in sorted(rows(lambda r: r["bench"] == "frame"), key=lambda x: (x[0]["slow_ms"], x[0]["load"], x[0]["fps"]))])
table("Crash", ["hold", "reps", "crashes", "detected after p50 / p99 / p99.9 / max us", "slots lost of 3", "frames", "frames without a slot", "last frame good after writer kill", "reader can map writable"],
      [[r["kind"], len(rs), sum(vals(rs, "crashes")), q4(rs, "detect"), med(rs, "slots_lost"), sum(vals(rs, "frames")), sum(vals(rs, "frames_without_slot")), all(vals(rs, "frame_good_after_writer_kill")), any(vals(rs, "reader_can_map_writable"))] for r, rs in rows(lambda r: r["bench"] == "crash")])
table("Stop over 1,000 queued actions of 100 us (us)", ["way", "PC", "reps", "stops", "stop p50 / p99 / p99.9 / max", "p99 range", "old actions started after the stop"],
      [[r["kind"], ld(r), len(rs), sum(x["stop"]["n"] for x in rs), q4(rs, "stop"), rng(rs, "stop", "p99"), med(rs, "stale_per_stop")] for r, rs in rows(lambda r: r["bench"] == "stop")])
table("Streaming cut-off (us)", ["way", "piece every us", "output takes us", "PC", "reps", "last stale piece p50 / p99 / p99.9 / max", "p99 range", "stale pieces per cut"],
      [[r["kind"], r["gap_us"], r["play_us"], ld(r), len(rs), q4(rs, "last_stale"), rng(rs, "last_stale", "p99"), med(rs, "stale_per_cut")] for r, rs in sorted(rows(lambda r: r["bench"] == "stream"), key=lambda x: (x[0]["gap_us"], x[0]["load"]))])
W = ["call_200", "call_4096", "call_8294400", "instantiate", "interrupt"]
table("WebAssembly component (us)", ["what", "PC", "reps", "p50 / p99 / p99.9 / max"],
      [[w, ld(r), len(rs), q4(rs, w)] for r, rs in rows(lambda r: r["bench"] == "wasm") for w in W])
print(f"\nRuns kept: {sum(map(len, G.values()))}; rejected because the PC was busy: {rej}.")
