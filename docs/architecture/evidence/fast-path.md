# Fast path: what the measurements say so far

Records the provisional measurements of the path from input to brain to output, taken on 2026-12-22. It is not kept current; [speed.md](../speed.md) holds the decisions and targets.

Measuring stopped before the plan was done: 95 of 429 planned runs count, plus smoke runs. The test code is on this repository's branch `spike/fast-path`, commit `696b87f532c4cc826707b1c7b30bd898c96a008a`, folder `spike/fast-path/`.

Raw results, a part of the files on that branch:

- [fast-path/partial.jsonl](fast-path/partial.jsonl): the planned runs behind the tables, rejected ones included. The first day's saturation runs, which this report discards, are left out.
- [fast-path/smoke.jsonl](fast-path/smoke.jsonl): the smoke runs of frames, crashes and stop.

The script `tables.py` on that branch prints the tables from `partial.jsonl`.

Labels: **[M]** measured by the plan, **[S]** seen only in a short smoke or hand run, **[I]** inferred.

## Conclusion (provisional)

| Decision | Recommendation | Rests on |
|---|---|---|
| Plugin boundary | Each plugin its own process. Core and brain adapter in one process where possible | A process adds about 1 to 4 us to the loop's p50 and 10 to 13 us to its p99, idle, one run each [M] |
| Event transport | Unix stream socket, 4-byte length, protobuf | As fast as our shared-memory ring at 2,000 events/s; simple; works from Go; can pass descriptors [M/I] |
| Not for events | gRPC on the fast path; a shared-memory ring | gRPC: about 2x the socket. Ring: no gain until far higher rates [M] |
| Frame transport | One memfd pool per source, passed once; per frame only slot and number. Slots = readers + 2; each reader's hold is stored under its name | Reference arrives in 13 us against 3.9 ms for a copy, busy PC, p50 [M]; no torn frame [S] |
| Wake | Kernel sleep: blocking read or epoll on the socket. No spinning | futex and eventfd are equal; spinning did not help and burned CPU on a busy PC [M] |
| Stop and cut-off | A separate control socket plus an epoch number on every action and piece; the output drops older epochs and checks before each action | 0.95 ms against 142 ms p50, busy PC [M] |
| Recording | A side thread fed by a bounded queue; never fsync on the path | fsync per event costs 3.6 ms p50 [M]; the side thread's idle cost is not measured |
| CPU priority | Give the fast path a higher CPU weight than background work | On a busy PC this matters more than the transport: loop p99 3.4 ms to 0.03 ms for the socket [M, 2 runs] |

What I would decide on now: separate processes, no pixel copies through sockets, a separate stop path with epochs.
What waits for quiet runs: the idle targets, frames when idle, recording cost, events per second.

## How to read the numbers

- PC: Ryzen 5 9600X, 12 threads, Linux 7.3.8, `powersave` governor. All values in microseconds, p50 / p99 / p99.9 / max.
- Clock: `CLOCK_MONOTONIC` in every process. Warm-up discarded: the first second. A paced run is 5 s at 2,000/s = 10,000 events.
- `t0` is taken just before the send, so the input's own timer lateness is not counted. Encoding and decoding are counted.
- **Every run shared the PC with other people's jobs.** "Idle" runs kept: others used 0.6 to 2.6 of 12 cores (median 1.8). 11 noisier ones were rejected.
- "Busy" = 12 threads of ours that never sleep, plus whatever else ran. A CPU quota was checked and never throttled us.
- **Idle rows are one run each**, not three. Busy rows are the median of 1 to 3 runs. p99.9 rests on about 10 events per run.
- [S] runs lasted one second with six benches at once. They show behaviour, not speed.

## 1 and 2. Events: one process against separate processes

200 B, 2,000/s, idle, **1 run each** [M]:

| Transport | input→brain | brain→output | loop | cores |
|---|---|---|---|---|
| Channel, threads | 2.7 / 7.7 / 20 / 79 | 2.5 / 7.9 / 14 / 201 | 5.3 / 14 / 40 / 204 | 0.02 |
| Channel, tokio tasks | 3.7 / 11 / 40 / 700 | 0.2 / 1.4 / 2.0 / 11 | 3.9 / 12 / 40 / 701 | 0.01 |
| **Socket** | 3.4 / 15 / 39 / 334 | 3.0 / 12 / 31 / 533 | **6.5 / 24 / 51 / 537** | 0.01 |
| Socket, tokio | 3.7 / 15 / 27 / 547 | 3.7 / 14 / 24 / 80 | 7.6 / 25 / 54 / 568 | 0.02 |
| Socket, Go plugins | 4.7 / 18 / 1,114 / 4,097 | 5.2 / 19 / 1,242 / 1,247 | 10 / 37 / 2,359 / 5,345 | 0.02 |
| gRPC | 6.1 / 28 / 115 / 550 | 6.6 / 28 / 285 / 500 | 13 / 56 / 377 / 565 | 0.04 |
| gRPC, Go plugins | 16 / 36 / 74 / 725 | 17 / 40 / 216 / 705 | 34 / 73 / 275 / 742 | 0.07 |
| Own ring, futex | 3.6 / 11 / 28 / 474 | 3.3 / 11 / 42 / 380 | 7.0 / 21 / 65 / 479 | 0.01 |
| Own ring, eventfd | 3.4 / 12 / 33 / 517 | 3.3 / 11 / 28 / 643 | 6.8 / 20 / 72 / 653 | 0.01 |

200 B, 2,000/s, busy PC [M]:

| Transport | runs | input→brain | brain→output | loop | loop p99, range | cores |
|---|---|---|---|---|---|---|
| Channel, threads | 3 | 1,503 / 8,710 / 13,117 / 15,608 | 1,499 / 5,853 / 9,643 / 9,644 | 3,004 / 10,866 / 14,004 / 15,631 | 6,712-20,666 | 0.01 |
| Channel, tokio tasks | 3 | 6.0 / 1,043 / 3,680 / 3,873 | 0.5 / 4.2 / 7.6 / 10 | 6.6 / 1,046 / 3,683 / 3,877 | 534-2,512 | 0.02 |
| **Socket** | 3 | 7.3 / 3,342 / 7,817 / 9,799 | 3.2 / 22 / 33 / 184 | 12 / 3,358 / 7,861 / 9,831 | 1,367-3,845 | 0.02 |
| Socket, tokio | 3 | 10 / 82 / 1,574 / 2,855 | 10 / 3,416 / 6,190 / 8,491 | 22 / 3,652 / 6,218 / 8,499 | 2,839-4,175 | 0.03 |
| Socket, Go plugins | 2 | 17 / 2,065 / 4,287 / 5,620 | 13 / 3,051 / 5,377 / 6,011 | 36 / 3,455 / 5,490 / 7,386 | 2,828-4,082 | 0.04 |
| gRPC | 2 | 17 / 2,656 / 5,515 / 8,053 | 15 / 753 / 2,932 / 3,621 | 32 / 2,906 / 6,180 / 8,477 | 2,780-3,032 | 0.05 |
| gRPC, Go plugins | 2 | 25 / 2,374 / 4,434 / 6,889 | 28 / 2,098 / 6,599 / 9,626 | 55 / 3,410 / 7,945 / 11,635 | 2,895-3,925 | 0.07 |
| Own ring, futex | 2 | 3.4 / 1,379 / 3,132 / 5,296 | 2.6 / 8.2 / 12 / 221 | 6.1 / 1,382 / 3,140 / 5,308 | 1,104-1,660 | 0.02 |
| Own ring, eventfd | 2 | 4.2 / 2,425 / 4,581 / 6,137 | 2.6 / 9.9 / 976 / 1,292 | 7.3 / 2,569 / 4,590 / 6,150 | 2,249-2,890 | 0.02 |
| Own ring, 50 us spin then futex | 2 | 5.4 / 2,004 / 4,237 / 5,333 | 54 / 675 / 2,267 / 3,429 | 58 / 2,297 / 4,397 / 5,498 | 2,241-2,352 | 0.19 |
| Own ring, always spinning | 2 | 2.4 / 4,024 / 11,393 / 14,156 | 1.0 / 4,919 / 9,570 / 11,196 | 295 / 6,917 / 12,867 / 16,596 | 5,251-8,583 | 1.29 |
| iceoryx2 | 2 | 13 / 2,430 / 4,188 / 6,054 | 6.5 / 36 / 1,004 / 3,496 | 22 / 2,490 / 4,241 / 6,092 | 2,371-2,610 | 0.05 |
| Socket, brain also a plugin (4 hops) | 2 | 11 / 2,902 / 6,602 / 9,616 | 7.4 / 1,995 / 6,386 / 6,789 | 18 / 3,589 / 10,576 / 15,070 | 3,562-3,616 | 0.04 |

The p99 ranges overlap for most transports on a busy PC, so do not rank them by it.
4 KiB, busy, 1 run each [M], loop p50 / p99: socket 20 / 1,509; tokio socket 24 / 762; ring 18 / 3,939; iceoryx2 40 / 2,837; gRPC 118 / 4,029; gRPC with Go 164 / 12,018.

Keeping the fast path fast on a busy PC, 2 runs each [M], loop:

| Transport | equal priority | other load at nice 19 | 100 us scheduler slice for us |
|---|---|---|---|
| Socket | 12 / 3,358 / 7,861 / 9,831 | 6.9 / **31** / 848 / 3,824 | 7.7 / 164 / 715 / 1,396 |
| Socket, tokio | 22 / 3,652 / 6,218 / 8,499 | 12 / 404 / 1,831 / 2,974 | 11 / 241 / 955 / 1,627 |
| Ring, futex | 6.1 / 1,382 / 3,140 / 5,308 | 6.4 / 194 / 2,062 / 3,078 | 6.3 / 138 / 547 / 1,248 |

The slice is set with `sched_setattr` and needs no privilege. Nice 19 stands in for a higher CPU weight [I].

**Missing:** idle repeats 2 and 3; idle rows for iceoryx2, spinning and the 4-hop path; all idle 4 KiB; 60 events/s, where deep CPU sleep (up to 350 us to leave, as the kernel reports) may show; **all events/s at saturation**. Saturation was run, but each run lasted under a second, so I discard it. The plan now uses longer runs.

## 3. Frames, 1920x1080 BGRA (8.3 MB)

Busy PC, 60 fps, 2 runs of 7 s each (420 frames, so p99.9 equals max) [M]. "Arrives" = the reader can start reading.

| Way | arrives | writer is busy | cores |
|---|---|---|---|
| Pixels through the socket | 3,890 / 19,320 / 30,935 max | 3,956 / 19,380 / 30,622 max | 0.12 |
| Copy into a memfd slot, send reference | 503 / 5,330 / 10,475 max | 545 / 5,685 / 8,186 max | 0.06 |
| **Drawn in the slot, reference by eventfd** | **13 / 3,883 / 7,348 max** | 6 / 3,965 / 5,575 max | 0.03 |
| Same, reference by socket | 19 / 3,254 / 4,766 max | 11 / 3,339 / 7,687 max | 0.03 |
| Same, read through a dma-buf (`/dev/udmabuf`) | 12 / 3,599 / 6,091 max | 6 / 2,883 / 6,180 max | 0.03 |
| New memfd for every frame | 6,695 / 17,256 / 26,014 max | 6,429 / 13,099 / 23,976 max | 0.23 |

Reading every pixel once then takes about 0.2 ms (0.7 ms with a new memfd per frame) [M]. 30 fps, busy, 1 run: same picture (copy 4,766, reference 12 p50).

Slow reader that holds each frame for 50 ms at 60 fps [S]:

| Way | writer held up, max | torn frames | reader gets |
|---|---|---|---|
| Pixels through the socket | 56 ms: the reader sets the pace | 0 | every frame, late |
| Pool with a named hold | 3 us | 0 of 21 | the newest; older ones skipped |
| Pool ignoring the hold (broken on purpose) | 3 us | 20 of 21 | shows that the torn check works |

In one more hand run with the pool (40 frames) a frame was at most 15.3 ms old when taken, under one 60 fps interval.
Its raw line was not kept. The 33 to 38 ms ages in the smoke file are the last frame of a run, after the writer had stopped.

Crash, 20 readers killed while holding a slot, 1 run each [S]:

| Hold | noticed after p50 / max | slots lost of 3 | frames with no free slot |
|---|---|---|---|
| Named per reader, cleared when its socket closes | 161 / 808 us | 0 | 0 of 40 |
| Anonymous count | 167 / 232 us | 3 | 36 of 40 |

- After killing the writer, the reader's last frame was still whole (2 of 2) [S].
- Sealed against new writable mappings (`F_SEAL_FUTURE_WRITE`), a reader could not map the frames writable [S]. `/dev/udmabuf` refuses a pool with that seal (`EINVAL`) [S], so a dma-buf pool gives up that protection.
- A memfd per frame is freed by the kernel when a reader dies [I], but costs 6.7 ms.

**Missing:** every idle frame row; slow reader and crash as measured runs with repeats; a third busy repeat.

## 4. Stop over 1,000 queued actions

Each action takes 100 us and is not interrupted, so about 50 us is the average floor. Busy PC, 2 runs, 600 stops (60 for the queue) [M]:

| Way | stop reaches the output, p50 / p99 / max | p99, range | old actions started after the stop |
|---|---|---|---|
| In the same queue | 142,470 / 246,267 / 246,267 | 225,633-266,900 | 979 |
| **Separate control socket + epoch** | 952 / 4,731 / 9,260 | 3,906-5,555 | 0.01 |
| Epoch in shared memory | 81 / 7,423 / 11,232 | 5,849-8,996 | 0.01 |
| One socket, output reads ahead into memory | 66 / 4,903 / 7,735 | 4,524-5,282 | 0.76 |
| One socket, at most 8 unanswered actions | 1,103 / 5,231 / 6,088 | 4,741-5,722 | 5.6 |

With 10 stops per way and no added load [S], p50: queue 97,514; control socket 57; shared memory 47; read-ahead 83; window 754.
I read the busy p99 as scheduler waiting [I], since four different ways land at 5 to 7 ms. Limiting the window bounds memory, but does not replace a separate stop path.
A slow brain with latest-only frames is the slow reader in question 3.

**Missing:** idle stop p99, and stop with a higher CPU weight. The stop target below depends on both.

## 5. Streaming answer cut off by new input

New input every 45 to 55 ms. Time from the new input to the last stale piece the output used; 0 = none. Busy PC, 2 runs [M]:

| Output | Brain only stops sending | Plus "older is void" on the control socket |
|---|---|---|
| Slow (1 ms a piece, a piece every 100 us) | 254,835 / 548,953 (p50 / p99), 205 stale pieces per cut | **0 / 3,157**, 0.24 stale pieces |
| Keeps up (a piece every 1 ms) | 0 / 958, 0.06 stale pieces | 0 / 4,955, 0.37 stale pieces |

In the slow case without the void message, only 27 and 39 of 100 answers ever reached the output.
When the output keeps up, the extra message brings nothing; I read the difference there as noise [I]. Speech is the slow case.

**Missing:** idle runs, third repeat.

## 6. Recording every event

200 B, busy PC, 2 runs (socket without recording: 3), loop [M]:

| Recording | socket | ring |
|---|---|---|
| None | 12 / 3,358 / 7,861 | 6.1 / 1,382 / 3,140 |
| Side thread, `fdatasync` every 100 ms | 17 / 3,007 / 5,547 | 8.9 / 2,604 / 4,332 |
| `write` on the path, no sync | 15 / 2,456 / 4,618 | 11 / 2,649 / 4,101 |
| `write` + `fdatasync` on the path, 60/s | 3,581 / 9,838 / 13,090 | not planned |

No event was dropped. The run-to-run spread hides any p99 cost: the socket's p99 was even lower with recording.
So this only shows that sync on the path is out. **Missing:** all idle runs, which are the ones that answer the question.

## 7. Batch

Dropped by the owner's decision; nothing was measured.

## 8. A WebAssembly component (wasmtime 52) per event

Busy PC, 2 runs, epoch interruption on, protobuf decoded on both sides [M]:

| What | p50 / p99 / p99.9 |
|---|---|
| Call with 200 B, answer back | 1.4 / 3.5 / 8.2 |
| Call with 4 KiB | 2.1 / 6.7 / 8.7 |
| Call with a whole frame (copied in) | 565 / 6,356 / 8,713 |
| New instance | 9.7 / 28 / 426 |
| Stop a plugin that never returns | 517 / 6,317 / 6,317 |

A call needs no wake-up, so it beats every process transport. It must copy a frame in, and it cannot open devices or GPUs by itself [I]. Good later for small filters and policies between input and brain; not a replacement for plugin processes. **Missing:** idle runs.

## What surprised me

1. The ring did not beat the socket at 2,000/s. The wake-up dominates, not the copy [I].
2. On a busy PC the thread channel was the worst: 3 ms p50, while two processes over a socket took 12 us. Probably the channel library yields its turn before it sleeps [I, not checked]. "Same process" is not automatically fast.
3. CPU priority cut the socket's busy p99 about 100 times (tokio socket 9, ring 7); no choice of transport came near that.
4. Spinning made a busy PC worse, not better.
5. iceoryx2: one of its three busy saturation runs ended with event 1,299 arriving where 1,024 was due, although it is set to block when full. Not investigated; it may be our use of it. It needs an answer before anyone adopts it.
6. dma-buf and the write seal exclude each other.

## What would change the recommendation

- **Socket → ring:** more than roughly 100,000 events/s on one link [I], or idle repeats where the ring's p99 is less than half the socket's.
- **Socket → gRPC:** if generated clients for many languages matter more than about 7 us p50 and 30 us p99 per loop. Its delay is small in absolute terms. Frames would still need a separate socket for descriptors.
- **Kernel sleep → short spin:** if the 60/s runs show wake-ups of hundreds of microseconds from deep CPU sleep.
- **memfd → dma-buf:** when MICA's monitor or a GPU hands over dma-bufs. Arrival cost is the same; only the seal is lost.
- **Separate processes → in-process:** nothing measured points there.

## Targets for v1.0.0 (provisional)

These are the report's proposal. The accepted targets are in [speed.md](../speed.md).

"Weighted" = PC busy, but the fast path has a higher CPU weight. 200 B events, empty brain.

| Segment | idle p50 / p99 | weighted p99 | basis |
|---|---|---|---|
| input → brain | 10 / 50 us | 1 ms | idle 3.4 / 15; weighted 28 [M] |
| brain → output | 10 / 50 us | 1 ms | idle 3.0 / 12; weighted 6 [M] |
| Whole loop | 20 / 100 us | 2 ms | idle 6.5 / 24; weighted 31, tokio 404 [M] |
| Frame reference → brain | 30 / 200 us | 5 ms | busy 13 / 3,883 [M]; idle not measured |
| Stop → output, beyond the running action | 100 us / 1 ms | 5 ms | busy p99 4,731 [M]; idle only [S] |
| New input → last stale piece | 100 us / 1 ms | 5 ms | busy p99 3,157 [M]; idle not measured |

With equal priority on a full PC none of the event targets hold (loop p99 3.4 ms). Set the weight, or accept that.

## Resume

334 runs are left: about 35 minutes of running (an estimate from 6.3 s per run), plus waiting for a quiet PC. Of the 95 done, 9 are idle.
Idle runs start only while the rest of the PC uses at most 3 of 12 cores, so a quiet hour is needed.

From a clone of `garamsh/adam` on branch `spike/fast-path`, in `spike/fast-path/` (build steps are in its `README.md`):

```sh
mkdir -p scratch
until python3 run.py results/2026-12-22-partial.jsonl scratch 60; do sleep 1; done
python3 tables.py results/2026-12-22-partial.jsonl
```

Where a shared machine admits heavy jobs through a gate, run each chunk through it (stop with Ctrl-C; a chunk ends within about 100 s). `<scratch parent>` is a directory on disk for temporary files, and `<admission gate>` is that machine's wrapper command with its own arguments:

```sh
D=$(mktemp -d -p <scratch parent>)
until <admission gate> -- python3 run.py results/2026-12-22-partial.jsonl "$D" 60; do sleep 1; done
rm -r "$D"
```

The last code change (longer saturation runs) has not been run yet. If a run fails, `run.py` prints `FAILED` and tries it again in the next chunk; a run that always fails would repeat forever, so look at the output.
