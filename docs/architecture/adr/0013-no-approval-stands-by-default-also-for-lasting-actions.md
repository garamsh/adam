# ADR 0013: No approval stands by default, also for lasting actions

> Status: accepted
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0005](0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md) put the approval checker by default on every device with lasting actions, so that an action that cannot be taken back would not run unasked. On a PC without a folder made for the agent, and on a robot arm, that asks a person before the agent can work. The owner decided on 2026-12-22 to replace the default. This ADR amends ADR 0005.

### Options rejected

| Option | Why not |
|---|---|
| Approval on by default for lasting actions | it asks too often and stops an agent that works alone |

## Decision

No approval stands by default, also for actions that cannot be taken back: the approval checker stands on a device or a route only where the body's spec puts it there. Turning it on takes one line in the spec, for a device or a route, or one option of Adam's command line.

These parts of ADR 0005 no longer hold:

- in the decision, "A checker is on by default for lasting actions" and the bullet "A device with lasting actions gets the approval checker";
- the rejected option "No checker unless the body's spec names one", which is now the design;
- the rejected option "Any other checker in the spec replacing the approval checker", and in the rejected option on each device declaring what is lasting, the reason that it "would remove the default";
- the consequences "A click whose effect nobody can tell", "A unit that the spec does not call contained is asked about" and "The default rests on the kind and on the spec" as statements about a default: they hold only where the approval checker is on;
- the sign "People turn the default approval off because it asks too often".

The rest of ADR 0005 stands: the approval checker and how an approval works, a kind's mark `always`, `never` or `unless contained`, `contained`, the journal of lasting actions, halt, the taint mark and the other checkers. The yes that a write token needs is given at [sluice](0012-sluice-is-the-door-of-each-box-we-close.md), not by the approval checker, and does not change.

## Consequences

- An agent works alone with no setting.
- On a person's own PC and on a robot arm, without the approval checker, a brain's lasting action goes straight through. What remains is the folder limits of the PC sandbox where the brain works through it, the limits a device declares, halt and the journal.
- An action that cannot be taken back runs unasked where nobody thought of turning approval on. The documents for users have to say so.

## Signs the decision was wrong

- A lasting action that a person would have refused does harm on a route with no approval checker.
- Most people who run a body turn approval on.
