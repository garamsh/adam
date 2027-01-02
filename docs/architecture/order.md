# Order

Governs what moves from where, the order of the work, and the points still open.

This is the accepted design of Adam. The contracts of step 1 are defined in `contract/proto/`, and of step 2 the launcher is built for Linux; nothing else described here is built.

## Current decisions

### What moves

| From | To |
|---|---|
| garam `specs/sandbox-capabilities` | MICA, history kept |
| garam `pkg/screen`, `browserpin`, `bot/browser` | Adam, the browser connection, a unit of its own |
| garam `claudeadapter`, `acpadapter`, `agentserver`, `agenthome`, `harnessproxy`, `api/agent` | Adam, brain plugins; `api/agent` is the start of the Body contract |
| garam `pkg/hostworkspace` | Adam, the PC sandbox connection |
| MICA `plugins/engines` | Adam's images |
| garam `internal/memory` | dropped, no user |
| garam: mailbox, hosting, declarations, tokens, tool proxy, operator, `podworkspace`, `containerworkspace` | stay; garam may drop the two workspace kinds later |
| MICA `plugins/display` | removed after garam-server's screen page has moved to the session |
| garam-server's screen page and terminal path | stay, and become clients of the session |

The [garam code map](evidence/garam-code-map.md) says what each package does. It was written before the design, and this table wins where they differ.

### What v0.1.0 builds

v0.1.0 is the first version. It runs one of our cluster bots on Adam, by commands and files. The other documents describe the whole design; this table alone says which part of it v0.1.0 builds.

- **Adam becomes the default engine of new cluster bots when the [comparison](comparison.md#the-rule) is passed.** v0.1.0 does not wait for that ([ADR 0024](adr/0024-the-comparison-and-the-move-of-the-bots-are-no-part-of-v0-1-0.md)). If that is before garam's first release, garam's first release has it; otherwise garam's next version does. The bots that exist move after that, one after another; until then only the one of [step 3](#the-steps) runs on Adam. [Moving the bots](comparison.md#moving-the-bots) names the exceptions and what takes the default back.
- **Neither waits for the other.** Building Adam does not wait for garam's release, and garam's release does not wait for Adam.

| Part | In v0.1.0 | Later |
|---|---|---|
| Core | devices and their numbers, holding, [seats](plugins.md#seats) and their hand over by the spec, routes without a checker, queues by delivery class, epochs, halt and cancel, the journal, the asking for open actions with a unit's identity, supervision of plugins | checkers, `ask` and approvals, `held` and `after`, `propose` and the `hand over` by the holder, the taint mark on actions |
| Kinds | `text`, `command`, `files`, `tools`; `speaker`, `microphone` and the arm's own kind for the [trial](#the-trial-before-the-contracts-settle) only | `monitor`, `pointer`, `keyboard`, `elements`, `memory`, `touch` |
| Connections | PC sandbox, MICA computer (`command` and `files`), [tool servers](brain.md#tool-servers) | screen and sound of a MICA computer, browser |
| Brains | the [LLM brain](brain.md); the [voice brain](voice.md), tried with fake sound only; a scripted brain for the trial only | Claude Code and Codex, the voice brain on real sound |
| Body contract | spec, `say`, events from a cursor, `halt` and `resume`, status; attaching a device, for the trial | answering an `ask`, checkpoint on request |
| SDK | Rust and Go | Python; frames by file descriptor, which the SDK in Rust has |
| Boxes | the launcher and its messages, a box for each plugin on a PC and in a cluster | what an [engine inside](computers.md#two-kinds-of-computer) needs |

- A spec that names a later part is refused with its name. It is never ignored: a spec that asks for a checker must not run without one.
- Until `memory` is built, a bot keeps its notes as files on its computer, as it does today.
- State that v0.1.0 saves counts as [tainted](core.md#what-stays-in-the-core-on-every-route) once the mark exists.
- The MICA connection uses the calls MICA serves today (`exec` and files of [node API v1](https://github.com/garamsh/garam/blob/3b7f69973ab75d25e3218a711921522e03526c31/specs/sandbox-capabilities/node-api.md)), so v0.1.0 waits for no MICA release. [Computers](computers.md#commands-and-files-in-v010) says how, and what of it has to be tried first.

### The steps

The goal is [adam#11](https://github.com/garamsh/adam/issues/11). Each step ends with something that runs, and garam works after each.

v0.1.0:

| Step | Work | Ends with | Issues |
|---|---|---|---|
| 1 | Contracts: the parts of the Plugin and Body contracts and the kinds named above, as alphas, with fakes and conformance suites, and the [messages between core and launcher](plugins.md#launcher) | the definitions, fakes and suites | [adam#2](https://github.com/garamsh/adam/issues/2) |
| 2 | Adam on one PC: core, launcher, PC sandbox, LLM brain, command line, sluice as a part of Adam with a box for each plugin | an agent does command-line work on one PC, and the [stability tests](failure.md#what-has-to-pass) that need no MICA computer, tool server or real bot pass | [adam#3](https://github.com/garamsh/adam/issues/3), [adam#4](https://github.com/garamsh/adam/issues/4), [adam#5](https://github.com/garamsh/adam/issues/5), [adam#18](https://github.com/garamsh/adam/issues/18), [adam#19](https://github.com/garamsh/adam/issues/19), [sluice#51](https://github.com/garamsh/sluice/issues/51) |
| 3 | One bot. First, on a real MICA computer: do the [ways to run a command and to make a file](computers.md#commands-and-files-in-v010) work? Then the MICA connection, tool servers, the rest of the stability tests, the tests of the [plugin containers](boxes.md#plugin-containers-in-a-cluster), and garam starting a body for a bot chosen by a setting | one bot on Kubernetes (k3s) works on Adam by commands and files, and the setting takes it back. Its 7 days of the [last stability test](failure.md#what-has-to-pass) go on after the release | [adam#6](https://github.com/garamsh/adam/issues/6), [adam#20](https://github.com/garamsh/adam/issues/20), [adam#4](https://github.com/garamsh/adam/issues/4), [adam#19](https://github.com/garamsh/adam/issues/19), [adam#8](https://github.com/garamsh/adam/issues/8), the one named address of [sluice#51](https://github.com/garamsh/sluice/issues/51) |
| 6 | The [trial](#the-trial-before-the-contracts-settle). It needs step 2 only and can run beside step 3 | an LLM, a realtime voice API and a simulated arm attach with no change to the core | [adam#16](https://github.com/garamsh/adam/issues/16), the tunnel test of [sluice#52](https://github.com/garamsh/sluice/issues/52) |
| 7 | Release v0.1.0: conformance as [compatibility](compatibility.md) says, signed images and documents. The repository is public without a licence, all rights reserved, as the owner decided | the release | [adam#10](https://github.com/garamsh/adam/issues/10) |

The next version. Steps 4 and 5 were v0.1.0's until [ADR 0024](adr/0024-the-comparison-and-the-move-of-the-bots-are-no-part-of-v0-1-0.md) and keep their numbers. The main run of step 4 is put off until the owner sets its budget.

| Step | Work | Ends with | Issues |
|---|---|---|---|
| 4 | The [comparison](comparison.md) of Claude Code and Adam on the same work | a result, and a yes or no by the rule written before the run | [adam#21](https://github.com/garamsh/adam/issues/21) |
| 5 | Adam becomes the default engine of new cluster bots, and then the present ones move one after another, by the [rule for moving](comparison.md#moving-the-bots) | no bot that works by commands runs on an adapter | [adam#156](https://github.com/garamsh/adam/issues/156) |
| 8 | MICA's session with `process`, monitor, pointer and keyboard on both VMMs, sleep and wake; the capabilities spec moves to MICA; MICA on one host without Kubernetes. `display/v1` stays | the session tested by MICA's own command line | [mica#1371](https://github.com/garamsh/mica/issues/1371), [mica#1372](https://github.com/garamsh/mica/issues/1372), [mica#1373](https://github.com/garamsh/mica/issues/1373), [mica#1374](https://github.com/garamsh/mica/issues/1374), [mica#1086](https://github.com/garamsh/mica/issues/1086) |
| 9 | The MICA connection on the session, with the screen kinds | the same agent works a screen, and the whole path is measured | [adam#23](https://github.com/garamsh/adam/issues/23) |
| 10 | Checkers and approvals, `memory`, Claude Code and Codex brains, the browser connection | garam can replace what is left of its adapters | [adam#7](https://github.com/garamsh/adam/issues/7) |
| 11 | The rest of garam moves: bots that need a screen or an engine, the screen page onto the session | garam's copies and `display/v1` are deleted. When the last bot on an old engine has moved, so is the way a cluster [swaps a model's key in](boxes.md#the-key-of-a-model-api) at the gateway | [adam#24](https://github.com/garamsh/adam/issues/24) |
| 12 | Sound and elements, the voice brain [on real sound](#what-stays-in-step-12), an open connection closed by sluice when its right is taken away, copies of computers | each of these works | [mica#1375](https://github.com/garamsh/mica/issues/1375), [sluice#52](https://github.com/garamsh/sluice/issues/52), [adam#9](https://github.com/garamsh/adam/issues/9) |
| 13 | The release, with MICA v0.5.0: the Wayland compositor as the screen driver's second implementation, restore across a VMM change, upgrade from the release before | the two releases | [mica#1376](https://github.com/garamsh/mica/issues/1376) |

### What blocks a release

- **Stability blocks.** v0.1.0 is not released while a [stability test](failure.md#what-has-to-pass) other than the real bot's fails, and no other cluster bot moves while any of them fails.
- **The 7 days of the real bot do not block v0.1.0.** What they find is mended in v0.1.1.
- **Speed does not block v0.1.0.** The [targets](speed.md#targets) stand and are measured, and the result is published with the release.
- **The [comparison](comparison.md) does not block v0.1.0.** No bot but the one of [step 3](#the-steps) moves to Adam before it is passed.
- The trial blocks the release, because the contracts [settle](compatibility.md#when-the-contracts-settle) only after it.

### The trial before the contracts settle

Three things that differ in nature attach before the Body and Plugin contracts [settle](compatibility.md#when-the-contracts-settle). The trial is step 6.

| Attached | Shows | How it is tried |
|---|---|---|
| An LLM | question and answer | the LLM brain does a small task with `command` and `files` from the command line |
| A realtime voice API | a constant flow in both directions, and speech cut off by new input | the [voice brain](voice.md) on the real API, with the fake sound devices below |
| A simulated robot arm | targets that carry a time, and a safe state when the link is lost | a scripted brain sends chunks of timed targets to the arm's own kind; the brain, the core and the link are cut in turn while it moves |

The fake sound devices are `tests/fake-sound`. They need no driver and no hardware:

- the `microphone` plays two recordings into the body at their real pace, by the body's clock, with silence between them. The second starts a stated time after the fake speaker plays the first sound of the answer, whenever the API begins it, so that it cuts the answer off;
- the `speaker` takes sound at the pace it would be played, writes what it played to a file, reports how far it got, and drops the rest at a cut-off;
- they are attached in two ways: by a connection plugin, and by the command line through the Body contract, as a host attaches a person's own. In both, one program holds the two devices, so the start of the second recording needs nothing from the contracts.

A run passes when the file holds nothing of the old answer after the cut-off, and the position the brain was told is the length of that answer in the file. CI runs it against a fake API that replays a recorded session, with no key and no network. The run against the real API is made by hand, since it needs a key and costs money. [The voice brain](voice.md#how-it-is-tried) says what it showed.

The simulated arm is `tests/arm`. It needs no hardware, and one program holds its three roles:

- `adam-arm attach` attaches the arm as a host attaches a person's own devices. The arm has a kind of its own, defined in the crate and not in `contract/proto/`, and moves by the body's clock. The time within which it is safe after a loss is a value of the device;
- `adam-arm brain` reads chunks of timed targets from a file and sends them a few at a time, before their time;
- each position the arm took, with its time, is a line of its output, so that a test reads what it did and not what it was told.

A run passes when, after each cut, the arm is at rest in its safe state within its declared time, with no jump on the way, and moves again only after it was enabled anew. `make lint-rust` fails when the core or its contracts name the arm.

### What stays in step 12

- sound from a MICA computer, on the drivers of [mica#1375](https://github.com/garamsh/mica/issues/1375);
- a person's own microphone and speaker, attached by a host;
- what a file cannot show: echo of the speaker in the microphone, the sound still in the hardware at a cut-off, and the cut-off time on real devices against its [target](speed.md#targets);
- a plugin that hears "stop" and may halt;
- the voice brain beside a slower brain in one body.

### Decisions elsewhere that this replaces

ADR numbers here are MICA's, at commit `829d084dc7debe4b6e2773e2317cbaca23de4533`, unless they name garam or its `bot/` module. Each repository records its own supersession; this table only says what changes.

| Decision in force | Now |
|---|---|
| ADR 0118 item 5: on a PC, serve the Kubernetes resources without Kubernetes, over a single-host store | one host serves the Computer contract and takes a `Sandbox` object, with no Kubernetes imitation |
| ADR 0194 erratum of 2026-12-21: garam keeps the capabilities spec | it moves to MICA, its main user and implementer |
| [garam ADR 0366](https://github.com/garamsh/garam/blob/146133dfd475e258403781fb8fc60a70da07e1cf/docs/architecture/adr/0366-a-bot-works-a-browser-a-phone-or-a-desktop-through-one-versioned-set-of-screen-tools-and-this-desktop-is-a-target-its-owner-turns-on-with-a-visible-stop.md) decision A, item 4: "The browser, android and ios capabilities go into sandbox-capabilities v1" | each keeps its own protocol behind a [connection](devices.md#connections) |
| ADR 0124 items 2 and 7, and `bot/` ADR 0099: the desktop sandbox is garam's | it is Adam's, for engines and for plugins |
| ADR 0123: engine tools through a "workspace MCP" | an MCP adapter at the Computer contract's edge, if a client wants one |
| `bot/` ADR 0059: memory on the computer's disk | in the body |

Items 2 and 3 of decision A of garam ADR 0366, the high-level versioned MCP tools and the one "target with a screen", are not replaced now. They stand until the rest of garam moves in [step 11](#the-steps). From then on, the browser connection and the brain that uses it own how a screen is offered to a model.

## Rationale

- [ADR 0012](adr/0012-sluice-is-the-door-of-each-box-we-close.md): sluice comes as a part of Adam, not as a layer under everything.
- [ADR 0017](adr/0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md): what v0.1.0 builds, the comparison before the move, the default engine of new bots, and what blocks the release.
- [ADR 0028](adr/0028-v0-1-0-waits-for-neither-7-days-of-a-bot-nor-an-openpgp-signature.md): why v0.1.0 waits for neither the 7 days of the bot nor an OpenPGP signature.
- [ADR 0024](adr/0024-the-comparison-and-the-move-of-the-bots-are-no-part-of-v0-1-0.md): why the comparison and the move of the present bots are in the next version.
- [ADR 0021](adr/0021-an-output-that-flows-is-one-action-that-takes-pieces.md): what speech and an arm need of the contracts before they attach.
- [ADR 0022](adr/0022-a-host-attaches-its-devices-as-a-connection-over-two-calls.md): how the command line attaches the fake sound devices.
- [ADR 0023](adr/0023-a-route-leads-to-a-seat-and-the-spec-hands-it-to-another-brain.md): why the hand over by the host is in v0.1.0 and the one by the holder is not.
- Contracts come first, so that both sides can be built against fakes.
- [ADR 0016](adr/0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md): three unlike things attach before the contracts settle, and the voice part does not wait for sound drivers. ADR 0017 moves the trial from the end of step 2 to step 6.
- [ADR 0015](adr/0015-a-brain-that-calls-a-model-api-holds-its-key.md): the brain holds its API's key, so a realtime API needs no key from sluice.
- `display/v1` stays until garam's screen page has moved, so that garam works after each step.
- [ADR 0009](adr/0009-long-term-memory-is-a-device-of-the-body.md) gives the reason for memory in the body; [computers](computers.md) and [MICA](https://github.com/garamsh/mica/blob/dev/docs/architecture/target.md) hold the others.

## Open questions

| Question | Answered by |
|---|---|
| p99 on a quiet machine, first frame after a wake, 1, 4 and 8 copies, element tree, microphone | the prepared tests on the branches `spike/fast-path` (this repository, see [Resume](evidence/fast-path.md#resume)) and `spike/drivers` (MICA), about an hour of a quiet PC |
| Whether the fields of each contract, defined in `contract/proto/`, hold | the fakes and suites of step 1, then the trial of step 6 |
| How a device that speaks UDP or is found on a local network is reached | when the first one is attached, after v0.1.0 |
| How the cluster's RBAC tells the roles person and agent apart with no policy server | step 8: the role is asked for as a resource of its own at `acquire` |
| Shared frames with more than one reader | step 8: the number of readers is stated at `acquire`, and a new pool is made when a reader is removed |
| Whether a bot may stay on Claude Code or Codex after step 11. They run commands themselves, so [the brain holding the key](boxes.md#the-key-of-a-model-api) does not fit them. Until the last of them has moved, the cluster's way of swapping a model's key in stays | the owner, before step 11 |
| When the main run of the [comparison](comparison.md#the-order-of-the-runs) is made | the owner, by setting its budget |
| Whether [two calls](body-contract.md#attaching-a-device) carry sound well over a network that loses packets | step 12, with a person's own microphone and speaker |
| The price of the MICA connection and of a checker on a route | step 3 and step 9 for the connection, step 10 for a checker |
| How an element tree and a screen are joined under one observation | with the `elements` driver, step 12 |
