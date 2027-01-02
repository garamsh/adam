# ADR 0031: The core knows no kind, and a part says only what it gives and what it uses

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Adam is to be the core of any body: an agent on a PC, a voice on a phone, a robot, a chip with a sensor. The Plugin contract of v0.1.0 knows three roles, and the core knows some kinds and models by name. Four bodies were walked through with the new [Link contract](../link.md), the last an arm with three models: one sees, one thinks in words, one moves. Two of these three are a connection and a brain at once, and no role fits them.

### Options rejected

| Option | Why not |
|---|---|
| A fourth role for a part that is both | the next body asks for a fifth |
| Two links for such a part, one for each side | one of the two can be lost alone, and that state needs a meaning of its own |
| A language that wires, changes and joins streams in the spec | who needs that writes a part, which can be tested |
| A lease with a time for who holds a device | a holder that is silent is lost already after the time of its link. Two clocks for one thing can disagree |
| `propose` to the holder | asking a device of the holder's does the same, with an end, a stop and an approval |

## Decision

1. **The core and the base of its contract name no kind**: no screen, sound, motor, text or model. CI holds this: the core cannot depend on the crate of the common kinds, and its tests use kinds that no release has.
2. **A part says what it gives, its devices, and what it uses, by kind, and nothing else of what it is.** A brain uses, a motor gives, a model that turns pictures into places does both, over one link.
3. **The spec joins them.** Where one part alone uses something, nothing has to be written. Where several do, each says under `uses` which part stands behind its own name for a thing. What does not fit is refused at the start, before anything moves, and the reason names both kinds.
4. **Many read a device and one holds it**, until it is released, its link is lost or the spec gives the device to another. The next holder's actions go to the device only after the device has answered the release.
5. **An action can say which other action it serves** (`under`). When that one ends or is stopped the core stops this one too, whatever the part between them does. An approval of that one counts for this one.
6. **No right grows on the way through a part.** `under` gives none. A device of a part that holds something lasting counts as lasting itself. What a part makes from something that is not trusted is not trusted.
7. **The state of a device is its own alone.** That something it relies on is missing is said by the end of an action or by no event, so two parts that use each other do not wait for each other. Two that act on each other in a circle are refused at the start.

This replaces the seats of [ADR 0023](0023-a-route-leads-to-a-seat-and-the-spec-hands-it-to-another-brain.md), whose hand over by the spec stands, and `propose` of [ADR 0003](0003-one-brain-holds-a-device.md).

## Consequences

- A new device or model is a part. The core and the base stay as they are.
- What the core does today for texts, models and boxes of commands moves into parts and into what starts them.
- All bodies run the code for several users, one with a single brain too. In the [prototype](../evidence/link-prototype.md) it was at most 37 KB.
- Shared memory for large pictures stays an exception: it is an addition that only bodies with a screen or a camera on the same machine use.

## Signs the decision was wrong

- A part has to be told what the other parts are before it can work.
- A change for one kind goes into the core.
- Specs with one brain need the words that are there for several.
