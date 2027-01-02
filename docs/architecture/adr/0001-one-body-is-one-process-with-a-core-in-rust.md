# ADR 0001: One body is one process, with a core in Rust

> Status: accepted; on a small board all parts are in that process, and the core is two crates ([ADR 0034](0034-the-core-is-split-into-deciding-and-running-and-on-a-small-board-all-parts-are-one-program.md))
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

One agent's fault, memory and rights must not reach another. Every event of a body passes its core, so the core's worst case matters. Much of the rest of a body waits on the network. The owner decided Rust where speed needs it and Go elsewhere.

### Options rejected

| Option | Why not |
|---|---|
| An operator or a daemon that runs many bodies | starting many is garam's work, and one process per body keeps faults and rights apart |
| Everything in Go | the core's worst case matters and a garbage collector is not ours to control. Go plugins over a socket had a p99.9 of 2.4 ms against 0.05 ms in Rust: one run, cause not shown, and gRPC with Go plugins had a better p99.9 than gRPC in Rust, so this is weak evidence |
| Everything in Rust | Rust gains nothing where the wait is the network |

## Decision

One body is one process: a Pod in a cluster, a process on a PC. The core is in Rust and knows no AI, MICA, screen or robot; the MICA connection and the rules checker are in Rust; brain plugins for LLM APIs, the PC sandbox, the approval checker and the edges are in Go, and plugin SDKs are in Rust, Go and Python.

## Consequences

- Adam has no operator and no multi-body daemon.
- Of an action's content the core reads the device name and the action type, never the arguments, so a new [kind of device](0011-a-device-kind-is-a-package-with-a-suite-proven-on-two-devices.md) does not change it.
- The project builds and keeps more than one language.

## Signs the decision was wrong

- Hosts need many bodies that cost too much as separate processes.
- The core needs knowledge of a specific device or model to work.
- A core in Go, measured on the same plan, meets the targets of the worst case.
