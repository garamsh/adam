# ADR 0009: Long-term memory is a device of the body

> Status: accepted
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A brain can be replaced. What an agent remembers should survive that. garam's `bot/` ADR 0031 says the bot owns memory, not its engine, and `bot/` ADR 0059 keeps it on the computer's disk.

### Options rejected

| Option | Why not |
|---|---|
| Memory owned by the brain | replacing the brain would lose it |
| Memory on the computer's disk | a brain outside the computer would read it through the files call, and a changed or discarded computer takes it along |
| garam's `internal/memory` package | no user |

## Decision

Long-term memory belongs to the body, as a device of the kind `memory`, with `remember` and `recall`. A brain's own working state is a separate opaque blob that the core stores and gives back. Memory entries and that blob carry the taint mark, or a replaced brain would take in as trusted what an earlier one read.

## Consequences

- A brain can be replaced and the memory stays.
- garam's `bot/` ADR 0059 is replaced for memory.
- The kind `memory` stays an alpha until a second store exists.

## Signs the decision was wrong

- A brain cannot do its work through `remember` and `recall` and keeps its long-term memory in its state blob.
