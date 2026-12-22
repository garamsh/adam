# Compatibility

Governs how the contracts hold for bodies and brains that come later, and how they change.

This is the accepted design for v1.0.0. Nothing described here is built.

## Current decisions

### What attaches without a change

| To attach | How | Change to the core? | Change to a kind? |
|---|---|---|---|
| MICA computer | connection; `monitor`, `pointer`, `keyboard`, sound, `elements`, `command`, `files` | no | no |
| PC sandbox | connection; `command`, `files` | no | no |
| Phone (Android, iOS) | connection over the phone's own protocol; `monitor`, `touch`, `elements`; rotation raises the generation | no | no; opening an app is a kind of the connection's maker |
| A browser of its own | connection; `monitor`, `pointer`, `keyboard`, `elements`, and page actions in a kind of its own | no | no |
| A person's own PC | connection; the same kinds, person first, not contained, so every command is lasting; no approval unless [turned on](core.md#lasting-actions) | no | no |
| Another VM or cloud sandbox | connection; `command`, `files` | no | no |
| Robot arm | connection; the maker's kind: joints with units and ranges, chunks of timed targets, watchdog; movement is lasting; no approval unless [turned on](core.md#lasting-actions) | no | no, a new kind |
| Humanoid | one unit, several devices, held separately; balance inside its own program | no | no, new kinds; a rate above what two process hops allow stays in the robot |
| Control model | brain: numbers in, chunks out, no text | no | no |
| Realtime voice model | brain; the person's microphone and speaker attached by the host through the Body contract; cut-off with how much was played | no | no |
| A brain that grows and learns while it runs | brain: state blob of any size, devices that come and go in the list | no | no |
| Several brains, fast and slow | one holds a device, others `propose`; `hand over`; an epoch per output | no | no |
| Outside training system | a host on the Body contract, or a brain or connection as plugin | no | no; it runs at the devices' own speed |

These rows are what the design intends. None has been tried.

What this shape does badly: a brain must know a kind to use it. A brain made for `pointer` cannot drive a maker's arm, and no list of devices changes that. The common kinds exist so that the usual hands do not have this problem.

### How the contracts change

- They are protobuf, with a breaking-change check in CI.
- An unknown field is ignored in an observation and refused in an action, by checkers and receivers alike.
- A kind of device has a major and a minor version; a registration states the exact one, and a route whose checker does not know it refuses.
- Each capability has its own version.
- After v1.0.0, a new version stands beside the old for two minor releases.
- A black-box conformance suite is published for each contract, with a fake of the other side.

### Implementations before v1.0.0

| Contract | Implementations or callers |
|---|---|
| Driver | two implementations: Xvfb and a Wayland compositor (built in [step 8](order.md#the-steps)) |
| Plugin | the connections above, two brains and two checkers |
| Body | one server by nature, Adam; a fake that passes the suite, and two callers: the command line and garam |
| Computer | one server by nature, MICA; a fake that passes the suite, and the `mica` command, garam's screen page and Adam's connection as callers |

One server for the Body and Computer contracts is an exception to the rule of two production implementations ([ADR 0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md)).

### Two devices for each kind

| Kind | First | Second |
|---|---|---|
| `monitor`, `pointer`, `keyboard` | MICA computer | browser over its own debugging protocol |
| `elements` | browser | MICA computer (AT-SPI) |
| `command`, `files` | PC sandbox | MICA computer |
| `speaker`, `microphone` | MICA computer | a person's own, attached by the host |
| `text` | command line | garam |
| `memory` | the built-in store | a second store; until there is one it stays an alpha |
| an arm (a maker's kind, not common) | simulated arm | not needed before v1.0.0; it stays an alpha and proves that a foreign kind registers |

## Rationale

- MCP as the inner contract was rejected: requests and answers in text, with no stop, frames or order.
- [ADR 0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md) and [ADR 0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md): protobuf contracts.
- [ADR 0006](adr/0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md) and [ADR 0011](adr/0011-a-device-kind-is-a-package-with-a-suite-proven-on-two-devices.md): connections and kinds.
- [ADR 0010](adr/0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md): what is left for later without a contract change.

## Open questions

- How a caller learns which elements a peer supports in the Plugin and Body contracts is not decided: [step 1](order.md#the-steps).
