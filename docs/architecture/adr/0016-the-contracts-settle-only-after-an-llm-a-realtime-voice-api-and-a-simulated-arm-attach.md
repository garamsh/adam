# ADR 0016: The contracts settle only after an LLM, a realtime voice API and a simulated arm attach

> Status: accepted; the place of the trial is changed by [ADR 0017](0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md)
> Date: 2026-12-26

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Adam is meant to stand between any input and any output. [Compatibility](../compatibility.md#what-attaches-without-a-change) lists what the design intends to attach, and none of it has been tried. The order of 2026-12-22 built the voice brain in step 7, after the other steps had come to rest on the contracts, because it waited for MICA's sound devices. The owner decided on 2026-12-26.

### Options rejected

| Option | Why not |
|---|---|
| Settling the contracts on paper and on fakes in step 1 | a contract tried on nothing real takes the shape its authors had in mind |
| Trying an LLM only | it asks and answers in turns, so it shows nothing about flow in both directions, cut-off or timed targets |
| The voice trial in step 7, with real sound devices | a change to the contracts would then reach everything built in steps 3 to 6 |
| Another structure in place of events | nothing found so far asks for one |

## Decision

The event structure stays. Before the Body and Plugin contracts settle, three things that differ in nature are attached to them:

1. an LLM: question and answer;
2. a realtime voice API: a constant flow in both directions, with speech cut off by new input;
3. a simulated robot arm: targets that carry a time, and a safe state when the link is lost.

The test is whether all three attach with no change to the core. Where one needs a change, the contract is corrected then, and the three are run again. Until they pass, the Body and Plugin contracts and the kinds the three use may change in any way, and none of them takes a beta name; this adds a condition to item 2 of [ADR 0014](0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md).

The trial ends step 2. The voice part runs there against the real API with fake sound devices, a recording as the microphone and a file as the speaker, so that it waits for no driver. Real sound stays in step 7.

## Consequences

- A brain for a realtime API is started in step 2 and finished in step 7.
- Step 4 and what follows build on contracts that three unlike things have used.
- A pass with fake sound devices proves the contracts and not a kind: `speaker` and `microphone` still need two devices that differ in nature.
- Step 2 takes longer.

## Signs the decision was wrong

- A later device or brain needs a change to the core although the three passed.
- Real sound in step 7 asks for a change to the contracts that the fake devices hid.
- The three pass at once and nothing in the contracts changes, so the trial only cost time.
