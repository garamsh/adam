# Body contract

Governs the outer contract of Adam, between a host (garam or any other) and one body, and the adapters at that edge.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The messages are defined in `proto/`, and nothing speaks them yet.

## Current decisions

- The contract is gRPC with an event stream. A push with a cursor replaces the long polls that garam uses today.
- A host can:
  - give the body its spec: plugins and kind packages by digest, connections, which units are [contained](core.md#lasting-actions) and their identities, which streams are trusted, routes and their checkers, limits, the models a brain may call and the name of its [key](boxes.md#the-key-of-a-model-api), never the key, and whether an [organisation's limit](boxes.md#an-organisations-limit-on-internet-access) on internet access is on;
  - `say`: text or data with its source (person, garam, web). It is accepted once it is [on the disk](core.md#inputs-and-the-brains-state), and a repeat under the same key is one input;
  - attach a device of the host's own, such as a person's microphone, speaker or camera, as devices of the [common kinds](devices.md#kinds);
  - subscribe to events from a cursor;
  - `halt` and `resume`;
  - answer an [`ask`](core.md#asking-a-person);
  - read status and take a checkpoint.
- Every caller is authenticated: by the peer identity of a socket that is in no box, or by a token or a client certificate over a network. No box can reach the contract.
- The rights are separate: read events, `say`, answer an `ask`, configure, `resume`. Whoever has any of them may `halt` or `cancel`. Attaching a device, taking a checkpoint and changing the spec need the right to configure.
- An answer to an `ask` records who gave it.
- A yes for a write token goes to the host, which tells [sluice](boxes.md#a-yes-for-a-write-token); it does not pass this contract.
- garam sends work as input, and reads speech, results and the [use](boxes.md#the-key-of-a-model-api) a brain reports as events.
- Every call can be sent again without harm, so a caller that got no answer sends it again.
- The spec crosses the contract as bytes, so that the core sees a field it does not know and refuses it.
- Whoever started the body asks for its status every 5 s. The core answers from its own loop, so one that gives no answer for 15 s hangs and is started again.
- MCP, A2A and ACP are adapters at this edge, never the inside.
- The contract has one server, Adam's core. This is an exception to the rule of two production implementations. In its place v0.1.0 has two independent production callers (the command line and garam), a fake server that passes the conformance suite, and a suite that is black-box. MICA's Computer contract has the same exception.

## Rationale

- [ADR 0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md): the choice and the rejected options.
- A realtime voice model needs the person's microphone and speaker, which belong to no connected thing. That is why a host attaches devices.

## Open questions

- An [output that flows](core.md#an-output-that-flows) to a device the host attached. The contract lets a host attach a speaker and names nothing that goes to it. It lacks the way there for pieces, for a cut-off that does not wait behind queued sound, and the way back for how far the output got: [step 6](order.md#the-steps), tried when the command line attaches the [fake sound devices](order.md#the-trial-before-the-contracts-settle).
