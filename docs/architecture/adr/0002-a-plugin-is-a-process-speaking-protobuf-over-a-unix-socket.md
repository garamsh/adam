# ADR 0002: A plugin is a process speaking protobuf over a Unix socket

> Status: accepted; on a PC and a server it stands; the contract also goes over other ways ([ADR 0032](0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md)), and on a small board a plugin is no process ([ADR 0034](0034-the-core-is-split-into-deciding-and-running-and-on-a-small-board-all-parts-are-one-program.md))
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A body connects devices and brains that third parties write. A hostile or broken one must not take the body down, and the path from input to brain to output must stay fast. A throwaway benchmark measured the choices on one PC ([report](../evidence/fast-path.md)); its numbers are provisional.

Measured, 200 B events at 2,000 a second, idle, one run each, loop p50 / p99: socket 6.5 / 24 µs, shared-memory ring 7.0 / 21 µs, gRPC 13 / 56 µs. Frames of 1920x1080, busy PC, p50: reference to a memfd slot 13 µs, copy into a slot 0.5 ms, pixels through the socket 3.9 ms. Halt behind 1,000 queued actions of 100 µs, busy PC, p50: own control socket with an epoch 0.95 ms, same queue 142 ms. A WebAssembly call: 1.4 µs, busy PC.

### Options rejected

| Option | Why not |
|---|---|
| Plugins as libraries in the core | one crash or leak takes the body down; it saves microseconds |
| gRPC on the inner path | about twice as long as the socket |
| Own shared-memory ring | gained nothing at 2,000 events a second |
| ROS 2, Zenoh, dora, iceoryx2 as the base | each ties the contract to its runtime, and a plugin can bridge them. One iceoryx2 run also skipped events here, cause not looked into |
| A central message broker | one more hop and one more thing to fail between two processes on one machine |
| MCP as the inner contract | requests and answers in text; no stop, no frames, no order |
| Spinning instead of sleeping | it did not help and burned CPU on a busy PC |
| A new memfd per frame | 6.7 ms |
| WebAssembly plugins | a frame must be copied in and a module cannot open devices or GPUs by itself (inferred); it suits small reflexes and checkers later |

## Decision

Each plugin is its own process and speaks protobuf over a Unix stream socket. Frames go by reference in memfd slots passed once, and halt has a socket of its own, with an epoch number on every action so that the output drops older ones.

## Consequences

- A process hop costs a few microseconds.
- The slots are the readers plus two, and each hold is stored under its reader's name, so a dead or slow reader costs nothing.
- A pool sealed against new writable mappings cannot also be a dma-buf.
- A rate above what a process hop allows has to stay inside the thing itself.
- On a busy PC, CPU priority matters more than the transport, so the launcher has to set it.

## Signs the decision was wrong

- More than roughly 100,000 events a second on one link (inferred), or idle repeats where the ring's p99 is less than half the socket's.
- Generated clients for many languages matter more than about 7 µs p50 and 30 µs p99 per loop: then gRPC, with a socket of its own for descriptors.
- Runs at 60 events a second show wake-ups of hundreds of microseconds from deep CPU sleep: then a short spin.
