# ADR 0034: The core is split into deciding and running, and on a small board all parts are one program

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0001](0001-one-body-is-one-process-with-a-core-in-rust.md) has one core with a process for each part. A small Linux board has little memory for many processes, and a chip has no operating system. In the core of v0.1.0 what is decided and what waits for sockets and the disk are in the same code, so a test of a kill or a cut link waits for real time.

### Options rejected

| Option | Why not |
|---|---|
| A second, small core | the rules for a loss would be written and proven twice |
| A store of plain files on small boards | it saves 1.1 MB and 1.9 MB of memory ([measured](../evidence/link-prototype.md)), within a target that holds without it, and the part that must not be wrong would exist twice |
| A program in this repository for each board | `run/` would know parts, and a maker's parts are not here |

## Decision

1. **The core is two crates.** `core/decide` takes words, the news that something is on the disk, and the time. It gives back what to send, what to write and whom to cut off. It has no clock, disk, socket, thread or task, and builds without the standard library. `core/linux` does what it says.
2. **Three sizes use the same words.** On a PC and a server each part is a process in a box. On a small Linux board the core and the chosen parts are one program. A chip has no core, only the piece that speaks for its devices.
3. **`run/board` is a library that takes a list of parts.** The program that names them is where they are shipped from: `packaging/` for Adam's own choice, a maker's repository for a robot. So nothing in `run/` names a part.
4. **Parts of one program trust each other.** There is no box between them. So the choice that Adam ships for a board leaves out the parts for commands and files, as [ADR 0015](0015-a-brain-that-calls-a-model-api-holds-its-key.md) requires where a brain holds a key. Who needs them starts them as a process in a box.
5. **The store is SQLite on every Linux.**
6. **Targets that CI holds**: 10 MB installed and 10 MB of memory on a small board, 32 KB of flash and 8 KB of memory for the piece on a chip, and nothing for a part or an addition that is left out.

## Consequences

- Hundreds of orders of kills and losses are tried in seconds, without a clock.
- When one part of a board's program dies, all start again and go on from the disk. The devices become safe by themselves meanwhile.
- The deciding code of v0.1.0 is replaced, not moved.

## Signs the decision was wrong

- `core/decide` needs to ask something and wait for the answer.
- One part's crash on a board takes the others down often enough that they are split into processes again.
