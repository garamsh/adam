# ADR 0032: One contract of words goes over every way, and replaces the Plugin contract

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

The Plugin contract of v0.1.0 has about 60 messages and takes for granted two Unix sockets, descriptors that are passed, frames of 16 MiB and a memory of actions on a disk. A chip with 20 KB of memory on a serial line has none of these. [ADR 0030](0030-the-betas-of-v0-1-0-hold-within-v0-1-alone-since-the-next-version-designs-the-contracts-anew.md) left room to design it anew. What older protocols had to repair was looked at too: MAVLink, CANopen, micro-ROS, ROS 2, LSP, MCP and Matter.

### Options rejected

| Option | Why not |
|---|---|
| A small contract for chips beside the present one | two sets of meanings for one stop, and a translator that has to get each loss right |
| MAVLink, CANopen or ROS 2 as the contract | none has a key by which an action is asked for after a loss, and a cancel [can be refused in ROS 2](https://design.ros2.org/articles/actions.html) |
| An encoding smaller than protobuf | protobuf fits: the chip's part of the prototype is under 15 KB with it |
| Ten words or fewer | `Bye`, `Settle` and `Stopped` were each tried without. What they say then hides in another word |
| A mark made by the chip | it has no randomness to rely on |

## Decision

1. **`adam.link` replaces `adam.plugin`**: 12 words that every part speaks, and additions that are sent only to who named them: flow, memory, erase, pools, checks and packages of kinds. Both sides use the same words with the same meaning, whether a brain speaks to the core or the core to a chip.
2. **The words are apart from the way.** A way has to give three lanes: urgent for a stop, sure, and loose for what is better lost than late. Where it cannot, [frames](../link.md#frames) for a serial line make them.
3. **The receiver says how large a word may be**, from 256 bytes to 1 MiB, and how many bytes of pieces it holds. The sender counts, and no piece is refused.
4. **The core makes the mark of a thing's memory**, and the thing keeps it exactly as long as that memory. To a mark that the core does not know it asks nothing, and gives a new one.
5. **A time is counted in microseconds from the start of the core's run** and never written to a disk. What an action was decided from is named by the time it was seen, since that alone passes from one model to the next.
6. **Kinds take numbers for what is sent often, and their packages leave out what is the same in each** (`adam.kind.v1beta2`). Delivery is the kind's word: every piece, only the newest, or with gaps.
7. **The [Body contract](../body-contract.md) keeps its words.** On a small board they go over a Unix socket in frames, without gRPC.

This changes [ADR 0002](0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md) in the way, not in protobuf; [ADR 0006](0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md) in that a device can come and go alone; [ADR 0018](0018-an-action-that-is-not-safe-to-repeat-is-written-down-before-it-is-sent.md) in when a thing is asked; and [ADR 0021](0021-an-output-that-flows-is-one-action-that-takes-pieces.md) in that pieces also flow out of an action and are never refused.

## Consequences

- One suite holds a program, a process and a chip to the same promises.
- Every part of v0.1.0 is written again or built with a new SDK. A part that names no message of the contract stays as it is.
- v0.2.0 has the new contract alone, and a body of v0.1 begins anew. The Body contract stays as it is. ADR 0030 allows to drop the old contract at once, and only the tests of this repository write parts to it by hand, so nobody would use a translation. The new body is built beside the old one and takes its place at once.
- `adam.link` is an alpha until an LLM, a voice and an arm have attached to it, as [ADR 0016](0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md) asks.

## Signs the decision was wrong

- A way needs a word of its own.
- A part for a chip cannot be written within 32 KB of flash and 8 KB of memory.
- Parts on a PC work around the limit on a word.
