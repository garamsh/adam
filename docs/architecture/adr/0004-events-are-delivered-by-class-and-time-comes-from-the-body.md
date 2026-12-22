# ADR 0004: Events are delivered by class, and time comes from the body

> Status: accepted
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
| The CloudEvents envelope inside | the names are used for exported events only |

## Decision

Every event belongs to a delivery class (stop, control, action and result, state, stream, log) that fixes what happens when its reader is slow. Time comes from the body's clock, a client sees gaps by sequence number, and v1.0.0 has no recorder.

## Consequences

- A slow reader never holds back a writer of state.
- A sender of actions is told to wait.
- A trace of a fault cannot be replayed in v1.0.0; when a recorder comes, it writes MCAP.

## Signs the decision was wrong

- A kind of data fits none of the classes.
- Faults cannot be traced without recorded events.
