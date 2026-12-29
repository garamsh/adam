# Compatibility

Governs how the contracts hold for bodies and brains that come later, and how they change.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. Nothing described here is built.

## Current decisions

### What attaches without a change

| To attach | How | Change to the core? | Change to a kind? |
|---|---|---|---|
| MICA computer | connection; `monitor`, `pointer`, `keyboard`, sound, `elements`, `command`, `files` | no | no |
| PC sandbox | connection; `command`, `files` | no | no |
| Phone (Android, iOS) | connection over the phone's own protocol; `monitor`, `touch`, `elements`; rotation raises the generation | no | no; opening an app is a kind of the connection's maker |
| A browser of its own | connection; `monitor`, `pointer`, `keyboard`, `elements`, and page actions in a kind of its own | no | no |
| A person's own PC | connection; the same kinds, person first, not contained, so every command is lasting; no approval unless [turned on](core.md#lasting-actions); a brain that holds a model API's key [cannot run on that PC](boxes.md#the-key-of-a-model-api) | no | no |
| Another VM or cloud sandbox | connection; `command`, `files` | no | no |
| Robot arm | connection; the maker's kind: joints with units and ranges, chunks of timed targets, watchdog; movement is lasting; no approval unless [turned on](core.md#lasting-actions) | no | no, a new kind |
| Humanoid | one unit, several devices, held separately; balance inside its own program | no | no, new kinds; a rate above what two process hops allow stays in the robot |
| Control model | brain: numbers in, chunks out, no text | no | no |
| LLM behind an API | brain; text in and out, [its API's key](boxes.md#the-key-of-a-model-api) in its own process | no | no |
| Realtime voice model | brain, with its API's key as above; the person's microphone and speaker [attached by the host](body-contract.md#attaching-a-device); cut-off with how much was played | no | no |
| A brain that grows and learns while it runs | brain: state blob of any size, devices that come and go in the list | no | no |
| Several brains, fast and slow | [seats](plugins.md#seats) that the spec gives to one brain or to several; one holds a device, others `propose`; a hand over; a cut-off names [one output](core.md#an-output-that-flows) | no | no |
| A person's camera, pictures | [as devices.md says](devices.md#sight) | no | no, a new kind |
| Outside training system | a host on the Body contract, or a brain or connection as plugin | no | no; it runs at the devices' own speed |

These rows are what the design intends. None has been tried. Three of them, an LLM, a realtime voice API and a simulated arm, are tried [before the contracts settle](#when-the-contracts-settle).

What this shape does badly: a brain must know a kind to use it. A brain made for `pointer` cannot drive a maker's arm, and no list of devices changes that. The common kinds exist so that the usual hands do not have this problem.

### When the contracts settle

- The Body and Plugin contracts settle after three things have attached to them: an LLM (question and answer), a realtime voice API (a constant flow in both directions, and cut-off) and a simulated robot arm (timed targets, and a safe state when the link is lost). [Order](order.md#the-trial-before-the-contracts-settle) says how they are tried.
- The test is whether all three attach with no change to the core. Where one needs a change, the contract is corrected then, and the three are run again.
- Until they pass, both contracts and the kinds the three use may change in any way, and none of them takes a beta name.
- The event structure stays as it is.
- The fake sound devices of the trial do not count as one of the [two devices for each kind](#two-devices-for-each-kind).

### How the contracts change

- They are protobuf, with a breaking-change check in CI that blocks a break in beta and `v1` names, and for alpha names runs and reports without blocking.
- A name carries its stage ([ADR 0014](adr/0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md)). A new contract, capability or kind begins as `v1alpha1`, becomes `v1beta1` in the target release (Adam v0.1.0, MICA v0.5.0; a part that Adam v0.1.0 does not build, in the release that builds it) and `v1` in 1.0.0. MICA's session is `session/v1alpha1` while it is built and `session/v1beta1` in MICA v0.5.0. The packages of the Driver, Computer, Body and Plugin contracts and the common kinds are named the same way.
- An unknown field is ignored in an observation and refused in an action, by checkers and receivers alike.
- A kind of device has a major and a minor version; a registration states the exact one, and a route whose checker does not know it refuses.
- Each capability has its own version.
- **What a peer supports, it says first.** The Plugin contract's first message each way, and the Body contract's `GetInfo`, name the contract and the additions to it that the side understands. A side sends what a later release added only when the other named it.
- A black-box conformance suite is published for each contract, with a fake of the other side.

| Name | What may change |
|---|---|
| alpha | anything, and the name may go, in any release, with no overlap; both sides pin the exact release. A kind without two devices that differ in nature stays an alpha, in the target release too |
| beta, from the target release through 0.x | what would break a caller gets a new name (`v1beta2`), and the old name works beside it for one minor release; the release notes name each such change and what a caller does |
| `v1`, from 1.0.0 | contracts proven in use become `v1`, and their last beta names work beside them for two minor releases; from then on a new version stands beside the old for two minor releases. A contract not yet proven stays a beta and says so |

- Within one beta or `v1` name, only what these compatibility rules call compatible changes.
- What is `v1` today keeps its name and its promise: the capabilities garam's connector uses now (`node-api/v1`, `suspend-memory/v1`, `claim-volume/v1` and the others of sandbox-capabilities). The objects of `sandbox.garam.sh` keep their names and their promise too. `display/v1` still ends as [order](order.md#the-steps) says, after garam's screen page has moved.
- An upgrade in 0.x is from the minor release before, as MICA's [cluster-upgrade.md](https://github.com/garamsh/mica/blob/dev/docs/operations/cluster-upgrade.md) says, and files in volumes are kept. This does not promise that the memory of a suspended computer outlives an upgrade ([mica#1364](https://github.com/garamsh/mica/issues/1364)).

### Implementations and callers

| Contract | Implementations or callers | Needed by |
|---|---|---|
| Driver | two implementations: Xvfb and a Wayland compositor (built in [step 13](order.md#the-steps)) | MICA v0.5.0 |
| Plugin | the PC sandbox and MICA connections, and the LLM brain; the voice brain and the simulated arm of the [trial](order.md#the-trial-before-the-contracts-settle). Two checkers in the next version | Adam v0.1.0 |
| Body | one server by nature, Adam; a fake that passes the suite, and two callers: the command line and garam | Adam v0.1.0 |
| Computer | one server by nature, MICA; a fake that passes the suite, and the `mica` command, garam's screen page and Adam's connection as callers | MICA v0.5.0 |

The rule of two production implementations before a stable v1 ([interfaces.md](../convention/interfaces.md)) belongs to 1.0.0. One server for the Body and Computer contracts is an exception to it ([ADR 0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md)).

### Two devices for each kind

| Kind | First | Second |
|---|---|---|
| `monitor`, `pointer`, `keyboard` | MICA computer | browser over its own debugging protocol |
| `elements` | browser | MICA computer (AT-SPI) |
| `command`, `files` | PC sandbox | MICA computer |
| `speaker`, `microphone` | MICA computer | a person's own, attached by the host |
| `text` | command line | garam |
| `tools` | a tool server over HTTP | one of another protocol; until there is one it stays an alpha |
| `memory` | the built-in store | a second store; until there is one it stays an alpha |
| an arm (a maker's kind, not common) | simulated arm | not needed for v0.1.0; it stays an alpha and proves that a foreign kind registers |

## Rationale

- MCP as the inner contract was rejected: requests and answers in text, with no stop, frames or order.
- [ADR 0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md) and [ADR 0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md): protobuf contracts.
- [ADR 0006](adr/0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md) and [ADR 0011](adr/0011-a-device-kind-is-a-package-with-a-suite-proven-on-two-devices.md): connections and kinds.
- [ADR 0014](adr/0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md): the stages in names and what each promises.
- [ADR 0016](adr/0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md): what attaches before the contracts settle.
- [ADR 0010](adr/0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md): what is left for later without a contract change.

## Open questions

None.
