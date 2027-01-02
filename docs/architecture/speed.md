# Speed

Governs the latency targets of a body, what has been measured, and how it is measured.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The measurements of the table below come from a throwaway benchmark, and [those of the core](#the-core-as-built) from the program.

## Current decisions

### Targets

T is a target and M is measured. The targets hold on one machine with the PC otherwise idle. The measured column is provisional: most of it was taken while other jobs ran.

| Part | p50 / p99, T | Seen so far, M |
|---|---|---|
| Input to brain, small event | 10 / 50 µs | 3.4 / 15 µs, one idle run |
| Brain to output | 10 / 50 µs | 3.0 / 12 µs, one idle run |
| Core loop with an empty brain, no checker on the route | 20 / 100 µs | 6.5 / 24 µs, one idle run |
| Halt to the device having it, beyond the running action | 0.1 / 1 ms | 0.95 / 4.7 ms, busy PC |
| New input to the last stale piece of an answer | 0.1 / 1 ms | busy p99 3.2 ms |
| Whole path on one host: brain, core, session, MICA, driver and back | 5 / 25 ms | not measured |

- The targets do not block v0.1.0 ([order](order.md#what-blocks-a-release)). CI runs the benchmark and reports a change, and the release notes give the numbers of the fixed machine, met or not.
- A route with a checker adds one more plugin in and out, about the same again as the core loop (expected, not measured).
- The targets of the core loop and of the whole path hold for actions that need no intent. One that needs it takes about 4 ms more. Whether a click can do without is looked at when the whole path is measured in [step 9](order.md#the-steps).
- A model's own thinking comes on top and is far larger.
- How often a value may pass the core to something that moves is said in [moving.md](moving.md#who-does-what).
- The whole path is also not measured over a network, and no target is set there.
- The targets and numbers inside a computer (pixel change, click, redraw, first frame after a wake) are [MICA's](https://github.com/garamsh/mica/blob/dev/docs/architecture/target.md).

### The core as built

Measured on 2026-12-27 by `ADAM_SPEED_ROUNDS=500 cargo bench -p adam-core --bench speed`: the program `adam-core` in an optimized build, an empty brain, and one process that plays the brain and the connection over their sockets. Three runs of 500 rounds on an AMD Ryzen 5 9600X (6 cores, 12 threads) that was running other jobs, with a load average of 15 to 24 over one minute. The benchmark ran at low CPU weight with a quota of 2 CPUs.

Each cell is the middle of the three runs, then the slowest.

| Measured | p50 | p99 | Target p50 / p99 |
|---|---|---|---|
| Core loop: the connection sends an event and has the brain's action, which needs no intent | 0.46 / 0.46 ms | 7.2 / 43 ms | 20 / 100 µs |
| New input to the cancel of what runs, at the connection | 0.27 / 0.33 ms | 2.5 / 22 ms | 0.1 / 1 ms, set for the last stale piece of an answer |
| Halt, from the request of a plugin to the connection having it | 0.06 / 0.38 ms | 1.0 / 8.7 ms | 0.1 / 1 ms |
| The same behind 1,000 actions that the connection had not read, 5 rounds a run | 0.06 / 0.06 ms | 0.06 / 0.06 ms | 0.1 / 1 ms |

The core loop and the cancel miss their targets, and so does the p99 of the halt. A run on an idle machine is not done.

### What the measurements decided

The raw results and every table are in the [fast-path report](evidence/fast-path.md).

- **One process per plugin, protobuf over a Unix socket.** A process costs a few microseconds. gRPC took twice as long, and a shared-memory ring gained nothing at 2,000 events a second.
- **Frames by reference** from a pool of memfd slots passed once: 13 µs against 3.9 ms for pixels through the socket and 0.5 ms for a copy into a slot (busy, p50). The slots are the readers plus two, and each hold is under the reader's name, so a dead or slow reader costs nothing.
- **Halt on its own socket, with an epoch number on every action**: 0.95 ms against 142 ms behind 1,000 queued actions (busy, p50). The cut-off of an [output that flows](core.md#an-output-that-flows) goes the same way, under the name of the output.
- **Priority matters more than transport on a busy machine**: with the other load at the lowest priority, the socket's loop p99 fell from 3.4 ms to 0.03 ms (two runs). No CPU weight was set in that run. The launcher sets CPU weights on a PC; in a cluster the Pod's CPU request does.
- **Never wait for the disk on the path**, with one exception on purpose: the [intent](core.md#what-stays-in-the-core-on-every-route) of an action, worth about 4 ms. Every action pays it that is lasting or not safe to repeat, in a contained computer too: each command, and later each click and key. A read, a pointer move and a file write in a contained computer do not. An [output that flows](core.md#an-output-that-flows) has one, and its pieces have none. Intents that wait at the same moment share one write. Inputs from the host and a brain's own records wait for the disk too, but only their sender waits, and no other event.
- WebAssembly (1.4 µs a call, busy) suits small reflexes and checkers later. It is not in v0.1.0.

### How it is measured

- Every loop is one OpenTelemetry trace with a span per part.
- A benchmark with an empty brain runs in CI to catch regressions, and on a fixed machine for the numbers.
- The whole path is measured when Adam first works the screen of a MICA computer: that measurement ends [step 9](order.md#the-steps).

## Rationale

- [ADR 0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md) records what these numbers decided and what would reopen it.

## Open questions

- Repeats on a quiet machine: idle p99, idle frames, events per second at saturation and recording cost. The [report](evidence/fast-path.md#resume) says how to finish them.
- The price of the MICA connection and of a checker on a route: [steps 9 and 10](order.md#the-steps).
- Halt has no idle p99 and no run with a CPU weight. Its target depends on both.
