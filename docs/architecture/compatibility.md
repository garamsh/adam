# Compatibility

Governs how the contracts hold for bodies and brains that come later, and how they change.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. Built are the contracts in `contract/proto/`, the suites of the Link contract, and what the table of [what was tried](#what-was-tried-and-what-is-not-carried-yet) names.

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
| Robot arm | as [moving.md](moving.md) says: a part that holds the arm and controls it; the maker's kind; no approval unless [turned on](core.md#lasting-actions) | no | no, a new kind |
| Humanoid | the same, with a device for what moves together; balance inside its own program | no | no, new kinds |
| Control model | a part that [uses a sense and gives or uses a hand](link.md#what-a-part-says-of-itself); numbers in, steps out, no text | no | no |
| LLM behind an API | brain; text in and out, [its API's key](boxes.md#the-key-of-a-model-api) in its own process | no | no |
| Realtime voice model | brain, with its API's key as above; the person's microphone and speaker [attached by the host](body-contract.md#attaching-a-device); cut-off with how much was played | no | no |
| A brain that grows and learns while it runs | brain: a state in records and snapshots of at most 256 MiB each, devices that come and go in the list, of the kinds that it named at its start | no | no |
| Several brains, fast and slow | [what each uses](link.md#what-a-part-says-of-itself), joined by the spec; one holds a device, others read it or ask a device of the holder's; a hand over; a cut-off names [one output](core.md#an-output-that-flows) | no | no |
| A chip without an operating system | [the piece for a chip](sizes.md) behind a serial line or USB | no | no |
| A person's camera, pictures | [as devices.md says](devices.md#sight) | no | no, a new kind |
| Outside training system | a brain or a connection as plugin. A host on the Body contract gives texts and reads the events, but sees no stream of a device and sends no action | no | no; it runs at the devices' own speed |

These rows are what the design intends with [the Link contract](link.md). The next table says which of them were tried with the contracts of v0.1.0.

#### What was tried, and what is not carried yet

Each row was walked through against the fields in `contract/proto/` at `d362f0cef450f2e686491346ed561a32eb33b7e7` and against the core, from the registration to the end of the connection. The programs, tests and suites that the table names are those of v0.1.0, which are in the tree at `13501e0f844262c684f08c532ea78e7392464239` and, but for `tests/bot`, gone since. What is not carried can be added later without breaking a peer, since [a side sends what a later release added only when the other named it](#how-the-contracts-change).

| To attach | Tried by | Not carried yet |
|---|---|---|
| MICA computer | `command` and `files`, by the tests of the MICA connection against a fake node API; the kinds of a screen by a fake screen, in the conformance suites | `elements` |
| PC sandbox | `tests/bot` | nothing |
| Phone, a browser of its own | nothing | `touch` and `elements` |
| A person's own PC | `command` and `files` in the PC sandbox | [`contained`](core.md#lasting-actions) |
| Another VM or cloud sandbox | nothing | a key for a connection that speaks a protocol other than HTTP. An agent on a Unix socket of the machine can hold one |
| Robot arm | a simulated arm, attached by a host | a device file, such as a serial port, in the box of a plugin; a range of a field whose ends are not whole numbers |
| Humanoid | nothing | parts of one unit that several brains hold; one device of a unit registered without new numbers for the others |
| Control model | a scripted brain that sends chunks to that arm | a device file, such as that of a graphics card, in the box of a plugin |
| LLM behind an API | the LLM brain against a fake API, in `tests/bot` | nothing |
| Realtime voice model | the voice brain with fake sound: against a fake API in CI, and against the real one by hand | which of the tokens used were sound |
| A brain that grows and learns while it runs | the state and the list of devices, by the brains above | a kind that the brain learns while it runs: it names its kinds once, in its first message |
| Several brains, fast and slow | two brains with a seat each, and the hand over by the spec, by the conformance suite of seats | `propose`, watching a device that another brain holds, the hand over by the holder, a text of a brain without the route of `host` |
| A person's camera | nothing | the kind |
| Pictures that a person sends | the fields are there (`text.Attachment`) | nothing |
| Outside training system | nothing | the streams of the devices for a host |

What this shape does badly: a brain must know a kind to use it. A brain made for `pointer` cannot drive a maker's arm, and no list of devices changes that. The common kinds exist so that the usual hands do not have this problem.

### When the contracts settle

- A contract between the core and its parts settles after three things have attached to them: an LLM (question and answer), a realtime voice API (a constant flow in both directions, and cut-off) and a simulated robot arm (timed targets, and a safe state when the link is lost). [Order](order.md#the-trial-before-the-contracts-settle) says how they are tried.
- The test is whether all three attach with no change to the core. Where one needs a change, the contract is corrected then, and the three are run again.
- Until they pass, the contract and the kinds the three use may change in any way, and none of them takes a beta name. The Body and Plugin contracts of v0.1.0 have passed. `adam.link` has not been tried.
- The event structure stays as it is.
- The fake sound devices of the trial do not count as one of the [two devices for each kind](#two-devices-for-each-kind).

### How the contracts change

- They are protobuf, with a breaking-change check in CI that blocks a break in beta and `v1` names, and for alpha names runs and reports without blocking.
- A name carries its stage ([ADR 0014](adr/0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md)). A new contract, capability or kind begins as `v1alpha1`, becomes `v1beta1` in the target release (Adam v0.1.0, MICA v0.5.0; a part that Adam v0.1.0 does not build, in the release that builds it) and `v1` in 1.0.0. MICA's session is `session/v1alpha1` while it is built and `session/v1beta1` in MICA v0.5.0. The packages of the Driver, Computer, Body and Plugin contracts and the common kinds are named the same way.
- **The names of v0.1.0** ([ADR 0029](adr/0029-which-names-are-betas-in-v0-1-0-and-what-in-them-is-not-promised.md)). `v1beta1` are the packages `body`, `plugin`, `core`, `kind` and `launcher`, and the kinds `text`, `command` and `files`. `v1alpha1` are the kinds `tools`, `speaker`, `microphone`, `monitor`, `pointer` and `keyboard`, and the packages `checker` and `pool`, which are the parts of the Plugin contract that are not promised yet.
- **The betas of v0.1.0 hold within v0.1 alone** ([ADR 0030](adr/0030-the-betas-of-v0-1-0-hold-within-v0-1-alone-since-the-next-version-designs-the-contracts-anew.md)). v0.1.0 and its patch releases break nothing in them. v0.2.0 puts [`adam.link.v1alpha1` and `adam.kind.v1beta2`](link.md) in the place of `adam.plugin` and of what serves it in `adam.core` and `adam.kind`, for small boards and chips too. **v0.2.0 has the new contract alone, and a body of v0.1 begins anew** ([ADR 0032](adr/0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md)). The Body contract stays as it is. A caller pins the exact release. The old name beside a new one, as the table below says of a beta, is promised from the new contracts on.
- **A field of a beta that holds a message of an alpha package is as little promised as that message.** The breaking-change check lets such a field change its type and nothing else. What is not promised and has no package of its own says so where it is defined.
- An unknown field is ignored in an observation and refused in an action, by checkers and receivers alike.
- A kind of device has a major and a minor version; a registration states the exact one, and a route whose checker does not know it refuses.
- **A rule of a kind that a reader does not know is refused**, unlike a field of an observation: [the whole package is](devices.md#kinds). So a kind that uses a new rule does not attach to a release from before the rule, and says why.
- **A core keeps the packages of the common kinds of the release before, from the first release that changes `kind.proto` on.** A package holds all that its kind imports, `kind.proto` too, so with it the digest of each common kind changes while its minor stays. A core with only the new packages would refuse every connection and host of the release before. It takes a registration by name, minor and digest, and holds each to the rules of its own package. Nothing of this is built, since no release has changed `kind.proto`, and it needs no change to a contract: a registration already states the digest. A list of the kinds built in, which `GetInfo` does not give yet, can hold two of one name and minor.
- Each capability has its own version.
- **What a peer supports, it says first.** The Plugin contract's first message each way, and the Body contract's `GetInfo`, name the contract and the additions to it that the side understands. A side sends what a later release added only when the other named it.
- A black-box conformance suite is published for each contract, with a fake of the other side.

| Name | What may change |
|---|---|
| alpha | anything, and the name may go, in any release, with no overlap; both sides pin the exact release. A kind without two devices that differ in nature stays an alpha, in the target release too |
| beta, from the target release through 0.x, those of Adam v0.1.0 excepted | what would break a caller gets a new name (`v1beta2`), and the old name works beside it for one minor release; the release notes name each such change and what a caller does |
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
- [ADR 0032](adr/0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md): the contract that comes next.
- [ADR 0030](adr/0030-the-betas-of-v0-1-0-hold-within-v0-1-alone-since-the-next-version-designs-the-contracts-anew.md): why the betas of v0.1.0 hold within v0.1 alone.
- [ADR 0029](adr/0029-which-names-are-betas-in-v0-1-0-and-what-in-them-is-not-promised.md): which names are betas in v0.1.0, and why checkers and pools are alphas beside them.
- [ADR 0010](adr/0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md): what is left for later without a contract change.

## Open questions

None.
