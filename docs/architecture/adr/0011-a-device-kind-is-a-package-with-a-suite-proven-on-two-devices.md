# ADR 0011: A device kind is a package with a suite, proven on two devices that differ in nature

> Status: accepted
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Devices register by kind ([ADR 0006](0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md)), and the core reads none of an action's content. What makes a kind reliable has to be enforced by other means. Third parties have devices that no common kind describes. A contract proven on one implementation takes its shape.

### Options rejected

| Option | Why not |
|---|---|
| Kinds only Adam defines | every new maker would wait for Adam |
| A kind that is v1 once written | it would take the shape of its one device |
| Ignoring unknown fields in actions | a checker would pass what it did not read and the device might act on it |
| Only a major version | a receiver and a checker could read one name in two ways after a field was added |
| Each connection saying which actions need an observation or a hold | it is part of what an action type means, and the same for every device of the kind |
| Form and freshness checked by each connection's own code | a mistake there would let a bad or stale action through, and nothing would show it |

## Decision

A kind is a package: messages, units and ranges, delivery class of each stream, what halt and neutral mean, the ends an action can have, and a test suite with a fake. For each action type it says whether it is lasting (always, never or unless contained), whether it needs an observation, and whether it needs no hold. It marks which streams are continuous, the only ones with a single intent for a hold, and says how it shows that a new action has the same target as an approved one. It has a major and a minor version: the name holds the owner's domain and the major, a registration states the exact version, several may be installed, and CI holds the minors of a major compatible. An unknown field is ignored in an observation and refused in an action, by checkers and receivers alike; a brain sends only what the version a device registered knows, and a route whose checker does not know that version refuses. Common kinds are Adam's; anyone else defines a kind under their own domain and asks nothing of Adam. A kind stays an alpha until its suite has passed on two devices that differ in nature.

The hardening is at four places: the core refuses at registration a definition whose digest differs from the package of exactly the stated version, values outside the kind's declaration, or an unknown kind with no package in the body's spec; a brain states the kinds it can use and is given no other; the receiver's code in the SDK, made from the kind, checks form, ranges, expiry and the named observation before the connection's own code runs; and anyone can run the suite, with no account and no hardware for the fakes.

## Consequences

- The SDK is the only supported way to receive, and the suite sends malformed, late and stale actions to prove it.
- A kind of one maker's device, such as the simulated arm's, stays an alpha.
- When two unrelated makers use one kind, it is looked at for the common set.

## Signs the decision was wrong

- Makers write their own receivers because the SDK does not fit their device.
- A common kind passes on two devices and still does not fit the third.
- The same device is described by many kinds that no brain has in common.
