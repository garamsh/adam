# ADR 0004: Events are delivered by class, and time comes from the body

> Status: accepted; "v1.0.0" in it means Adam v0.1.0 ([ADR 0014](0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md))
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Stop, commands, screen state, sound and traces have different needs when a reader is slow. Tests must control time. A lost connection must not deliver an old click late. Fsync per event cost 3.6 ms p50 on a busy PC ([report](../evidence/fast-path.md#6-recording-every-event)).

### Options rejected

| Option | Why not |
|---|---|
| One queue with one rule | a stop behind 1,000 queued actions took 142 ms |
| Wall clock time | a test cannot drive it, and it jumps on a restore |
| A recorder in v1.0.0 | no step needs it; a recorder is one more subscriber and can come later |
| Sync to disk on the path | 3.6 ms per event |
| Every control event kept | a queue that may never drop and may never block has no bound |
| A held action keeping its place in the queue | one question to a person would stop a device for days |
| Events and waiting asks without a limit | a brain or a slow host could fill the body |
| The CloudEvents envelope inside | the names are used for exported events only |

## Decision

Every event belongs to a delivery class (stop, control, action and result, state, stream, log) that fixes what happens when its reader is slow. Time comes from the body's clock, a client sees gaps by sequence number, and v1.0.0 has no recorder.

Queues are bounded. `ask`, `say`, `propose` and `hand over` are of the class action, and progress is state. Control keeps only the latest for each device or lease. A held action leaves the queue and is answered `held`, and later actions go on unless they name it as `after`. `after` names the first action's repeat key. The waiting action goes on only when the first ended `done`, under whatever key a new action for it has, and that new action names the approval. In every other case (refused, voided, failed, cancelled, expired, `gone`, `uncertain`) the waiting action ends `cancelled`, since it was decided on the expectation that the first had happened. A brain has a limit of waiting asks, 16 unless the spec says otherwise, and more are refused as `busy`. Events are kept for a stated size and time, and an older cursor is answered `expired` with the present state. The core never blocks on a write: actions in flight are limited for each brain and device with room kept for their results, and a plugin that does not go on reading is ended.

## Consequences

- A slow reader never holds back a writer of state.
- A sender of actions is told to wait.
- A trace of a fault cannot be replayed in v1.0.0; when a recorder comes, it writes MCAP.

## Signs the decision was wrong

- A kind of data fits none of the classes.
- Faults cannot be traced without recorded events.
