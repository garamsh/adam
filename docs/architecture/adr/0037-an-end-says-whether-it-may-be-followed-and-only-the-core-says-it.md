# ADR 0037: An end says whether it may be followed, and only the core says it

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

An event and an input say whether they may hold an instruction, and the spec decides it. The end of an action said nothing. A device of the kind `skills` gives its list in an event and the text of a skill in the end of a read, and the user of the device has to know of both whether to follow them.

### Options rejected

| Option | Why not |
|---|---|
| The user applies the mark of the list to what it reads | the mark of a stream is not the mark of the device: a spec may trust the one stream alone |
| The device says it in what it returns | what a part says of itself decides nothing |
| The user reads the spec | it has no spec, and only the core knows what a part has read |

## Decision

1. **`Ended.trusted` says whether what an end says may be followed as an instruction.**
2. **Only the core writes it, from the body's spec**: set where the spec trusts the whole device of the action, and the part has read nothing that may not hold an instruction.
3. **What a device side writes there is dropped.**
4. **Not set means that it may not.**

## Consequences

- A user of a device follows the text of an end only with the mark. Against a core that writes nothing there, it follows none.
- A spec that wants what a device returns to be followed names the device, not a stream of it.

## Signs the decision was wrong

- A part has to give ends of which some may be followed and others not, from one device.
