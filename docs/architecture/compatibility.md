# Compatibility

Governs how the contracts hold for bodies and brains that come later, and how they change.

This is the accepted design for v1.0.0. Nothing described here is built.

## Current decisions

### What attaches without a change

| To attach | Contract used | Needs a change? |
|---|---|---|
| Phone (Android, iOS) | Computer: `monitor`, `touch`, `elements`; rotation raises the generation | no; an app-level action is a new action type |
| Robot arm | Plugin: joints with units and ranges, chunks of timed targets, watchdog | no |
| Humanoid | several devices, held separately; balance inside its driver | no; a rate above what a process hop allows stays in the driver |
| Another VM or cloud sandbox | Computer, base only, or a wrapping plugin | no |
| A person's own PC | Computer without `sleep`, person first, agreement to attach | no |
| Control model | brain plugin: numbers in, chunks out, no text | no |
| Realtime voice model | brain plugin; the person's microphone and speaker attached through the Body contract; cut-off with how much was played | no |
| A brain that grows and learns while it runs | brain plugin: state blob of any size, streams that come and go | no |
| Several brains, fast and slow | one holds a device, others `propose`; `hand over`; an epoch per output | no |
| Outside training system | any contract, as a client | no; it runs at the computer's own speed |

These rows are what the design intends. None has been tried. Which contract each computer, phone and robot attaches by (the middle column of those rows): This part is being decided.

### How the contracts change

- They are protobuf, with a breaking-change check in CI.
- Unknown fields and names are ignored.
- Each capability has its own version.
- After v1.0.0, a new version stands beside the old for two minor releases.
- A black-box conformance suite is published for each contract, with a fake of the other side.

### Implementations before v1.0.0

| Contract | Implementations or callers |
|---|---|
| Computer, base | two implementations: MICA, the PC sandbox |
| Computer, devices | MICA, and the browser as a computer of its own ([step 5](order.md#the-steps)) if it serves them. If it does not, devices have one implementation and are marked so |
| Driver | two implementations: Xvfb and a Wayland compositor (built in [step 8](order.md#the-steps)) |
| Plugin | at least a computer, a simulated arm and two brains |
| Body | one server, Adam's core, and two callers: the command line and garam ([ADR 0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md)) |

## Rationale

- MCP as the inner contract was rejected: requests and answers in text, with no stop, frames or order.
- [ADR 0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md) and [ADR 0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md): protobuf contracts.
- [ADR 0010](adr/0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md): what is left for later without a contract change.

## Open questions

- Whether the browser serves the devices of the Computer contract: [step 5](order.md#the-steps).
- How a caller learns which elements a peer supports in the Plugin and Body contracts is not decided: [step 1](order.md#the-steps).
