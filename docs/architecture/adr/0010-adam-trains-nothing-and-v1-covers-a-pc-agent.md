# ADR 0010: Adam trains nothing, and v1.0.0 covers a PC agent

> Status: accepted; "v1.0.0" in it means Adam v0.1.0 ([ADR 0014](0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md)); what v0.1.0 has is narrowed by [ADR 0017](0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md)
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Brains that are not LLMs ask for seeded reset, stepping and reward channels when they train ([brain needs](../evidence/brain-needs.md)). Phones and robots are future bodies. The first version has to be finished.

### Options rejected

| Option | Why not |
|---|---|
| Training in Adam | the owner decided that training happens elsewhere |
| Fields reserved for training | an outside system attaches by the same contracts and keeps its reward and end signals as its own events |
| A phone, a real robot or a camera in v1.0.0 | they can be added later without a contract change |
| A Plugin contract proven only by computers | it would take the shape of a desktop |

## Decision

Adam does no training, now or later: an outside system attaches by the same contracts. v1.0.0 has commands, files, screen, pointer, keyboard, sound, browser and the element tree; a phone, a real robot and a camera come later without a change to the core or to a common kind, and a simulated arm proves the Plugin contract. The owner decided both.

## Consequences

- There is no step mode, so an outside system runs at the computer's own speed.
- `touch` is a common kind that v1.0.0 does not build; `camera` and `clipboard` are names kept for later in MICA's contract.

## Signs the decision was wrong

- An outside training system cannot work through the public contracts.
- Adding the phone or the real robot needs a change to the core or to a common kind.
