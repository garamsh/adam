# ADR 0003: One brain holds a device

> Status: accepted; `propose` is replaced and the holder is found by what a part uses ([ADR 0031](0031-the-core-knows-no-kind-and-a-part-says-only-what-it-gives-and-what-it-uses.md))
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A body may run several brains, fast and slow, and reflexes beside them. Two writers to one arm or one keyboard are not safe. A brain can hang without dying, and the core would go on renewing the lease while a machine moves with nobody in control.

### Options rejected

| Option | Why not |
|---|---|
| A separate reflex role | a right to halt or cancel does the same |
| Several brains writing one device | no one decides between them |
| One epoch for the whole body | cutting off speech would also cancel the slow brain's work on another device |
| A limit only for a brain that dies | it misses a brain that hangs |

## Decision

Exactly one brain holds each device at a time; others `propose` to the holder, and the holder or the host may `hand over`, only to a brain that is on that route; a `hand over` ends the approvals that name the old holder. An action that the kind marks as needing no hold, such as `recall` or reading a file, a watching brain may send too, since it changes nothing that two writers could fight over. The core renews a lease with each connection by heartbeat, and a connection that loses the core makes its devices neutral and stops renewing outside, so that a dead core leaves nothing moving. `halt` and `cancel` are rights any plugin may be given, not a role, and each device declares limits that its connection or the thing itself enforces: the longest time without a fresh command while moving, what each continuous value does then, and whether it must be re-armed.

## Consequences

- A reflex passes neither brain nor checkers, which is acceptable because it can only take away.
- Every connection, or the thing behind it, carries a watchdog.
- A machine that must be safe without its program needs that in its hardware.
- The conformance suite has to kill the brain, the core and the plugin program in turn.

## Signs the decision was wrong

- Brains need to write one device together, and `propose` and `hand over` add delay that breaks a task.
- A reflex needs to act rather than only stop, so that halt and cancel are not enough.
