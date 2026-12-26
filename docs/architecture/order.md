# Order

Governs what moves from where, the order of the work, and the points still open.

This is the accepted design for Adam v0.1.0. Nothing described here is built.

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

### The steps

The goal is [adam#11](https://github.com/garamsh/adam/issues/11).

Each step ends with something that runs, and garam works after each. garam 0.1.0, codehub and the move to our own service come before implementation starts. These steps are the round after that, and in it all cluster bots move to Adam.

| Step | Work | Ends with | Issues |
|---|---|---|---|
| 0 | This design, its evidence and its records in both repositories; issues rewritten; MICA's rename. No product code | the design readable from the public repositories | none |
| 1 | Contracts: the four definitions and the common kinds, their fakes and conformance suites, all as alphas that the [trial](#the-trial-before-the-contracts-settle) may still change. The capabilities spec moves to MICA. The licence is chosen here, since others need it to use the suites | the definitions, fakes and suites | [adam#2](https://github.com/garamsh/adam/issues/2), [mica#1371](https://github.com/garamsh/mica/issues/1371) |
| 2 | Adam on one PC: core with device list, routes and halt, an empty brain, a simulated arm with a kind of its own, and the speed benchmark; launcher and PC sandbox connection; the approval checker, off until a spec or an option [turns it on](core.md#lasting-actions); sluice as a part of Adam, with a box for each plugin; an LLM brain; the command line and `memory`; a voice brain with fake sound devices; the [trial](#the-trial-before-the-contracts-settle) | an agent does command-line work on one PC, and the three of the trial attach with no change to the core | [adam#3](https://github.com/garamsh/adam/issues/3), [adam#4](https://github.com/garamsh/adam/issues/4), [sluice#51](https://github.com/garamsh/sluice/issues/51), [adam#5](https://github.com/garamsh/adam/issues/5), the first part of [adam#9](https://github.com/garamsh/adam/issues/9), the tunnel test of [sluice#52](https://github.com/garamsh/sluice/issues/52) |
| 3 | MICA's session with `process`, monitor, pointer and keyboard on both VMMs, sleep and wake; tested by its own command line; MICA on one host without Kubernetes, since step 4 joins the two on one PC. `display/v1` stays. Can run beside step 2 | the session tested by MICA's own command line | [mica#1372](https://github.com/garamsh/mica/issues/1372), [mica#1373](https://github.com/garamsh/mica/issues/1373), [mica#1374](https://github.com/garamsh/mica/issues/1374), [mica#1086](https://github.com/garamsh/mica/issues/1086) |
| 4 | Joined: the MICA connection, on the contracts the trial settled | the same agent works a screen, and the whole path is measured | [adam#6](https://github.com/garamsh/adam/issues/6) |
| 5 | Claude Code and Codex brains, the rules checker, the browser connection. Before garam replaces its adapters, the cluster tests of the plugin wrapper pass | garam can replace its adapters | [adam#7](https://github.com/garamsh/adam/issues/7) |
| 6 | garam moves over: bodies in place of adapters for all cluster bots, the screen page onto the session | garam's copies and `display/v1` are deleted, and so is the way a cluster [swaps a model's key in](boxes.md#the-key-of-a-model-api) at the gateway | [adam#8](https://github.com/garamsh/adam/issues/8) |
| 7 | Sound and elements, the voice brain [on real sound](#what-stays-in-step-7), an open connection closed by sluice when its right is taken away, copies of computers | each of these works | [mica#1375](https://github.com/garamsh/mica/issues/1375), [sluice#52](https://github.com/garamsh/sluice/issues/52), [adam#9](https://github.com/garamsh/adam/issues/9) |
| 8 | Adam v0.1.0 and MICA v0.5.0: conformance as [compatibility](compatibility.md) says, the Wayland compositor as the screen driver's second implementation, restore across a VMM change, upgrade from the release before, documents | the two releases | [mica#1376](https://github.com/garamsh/mica/issues/1376), [adam#10](https://github.com/garamsh/adam/issues/10) |

### The trial before the contracts settle

Three things that differ in nature attach before the Body and Plugin contracts [settle](compatibility.md#when-the-contracts-settle). The trial ends step 2.

| Attached | Shows | How it is tried |
|---|---|---|
| An LLM | question and answer | the LLM brain does a small task with `command` and `files` from the command line |
| A realtime voice API | a constant flow in both directions, and speech cut off by new input | a voice brain on the real API, with the fake sound devices below |
| A simulated robot arm | targets that carry a time, and a safe state when the link is lost | a scripted brain sends chunks of timed targets to the arm's own kind; the brain, the core and the link are cut in turn while it moves |

The fake sound devices need no driver and no hardware:

- the `microphone` plays two recordings into the body at their real pace, by the body's clock, with silence between them. The second starts a stated time after the fake speaker plays the first sound of the answer, whenever the API begins it, so that it cuts the answer off;
- the `speaker` takes sound at the pace it would be played, writes what it played to a file, reports how far it got, and drops the rest at a cut-off;
- they are attached in two ways: by a connection plugin, and by the command line through the Body contract, as a host attaches a person's own. In both, one program holds the two devices, so the start of the second recording needs nothing from the contracts.

A run passes when the file holds nothing of the old answer after the cut-off, and the position the brain was told is the length of that answer in the file. CI runs it against a fake API that replays a recorded session, with no key and no network. The run against the real API is made by hand, and its result is in the pull request that closes the trial.

### What stays in step 7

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

Items 2 and 3 of decision A of garam ADR 0366, the high-level versioned MCP tools and the one "target with a screen", are not replaced now. They stand until garam moves over in [step 6](#the-steps). From then on, the browser connection and the brain that uses it own how a screen is offered to a model.

## Rationale

- [ADR 0012](adr/0012-sluice-is-the-door-of-each-box-we-close.md): sluice comes as a part of Adam, not as a layer under everything.
- Contracts come first, so that both sides can be built against fakes.
- [ADR 0016](adr/0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md): three unlike things attach before the contracts settle, and the voice part does not wait for sound drivers.
- [ADR 0015](adr/0015-a-brain-that-calls-a-model-api-holds-its-key.md): the brain holds its API's key, so a realtime API needs no key from sluice.
- `display/v1` stays until garam's screen page has moved, so that garam works after each step.
- [ADR 0009](adr/0009-long-term-memory-is-a-device-of-the-body.md) gives the reason for memory in the body; [computers](computers.md) and [MICA](https://github.com/garamsh/mica/blob/dev/docs/architecture/target.md) hold the others.

## Open questions

| Question | Answered by |
|---|---|
| p99 on a quiet machine, first frame after a wake, 1, 4 and 8 copies, element tree, microphone | the prepared tests on the branches `spike/fast-path` (this repository, see [Resume](evidence/fast-path.md#resume)) and `spike/drivers` (MICA), about an hour of a quiet PC |
| The exact fields of each contract | step 1, against the fakes |
| How a device that speaks UDP or is found on a local network is reached | when the first one is attached, after v0.1.0 |
| How the cluster's RBAC tells the roles person and agent apart with no policy server | step 1: the role is asked for as a resource of its own at `acquire` |
| Whether plugin containers in a cluster are isolated from each other | the wrapper's tests in step 5; until then isolation is claimed for a PC only |
| Shared frames with more than one reader | step 1: the number of readers is stated at `acquire`, and a new pool is made when a reader is removed |
| Whether Claude Code and Codex stay among the cluster bots. They run commands themselves, so [the brain holding the key](boxes.md#the-key-of-a-model-api) does not fit them, and the cluster's way of swapping a model's key in is removed in step 6 | the owner, when the next round starts |
| What an [output that flows](core.md#an-output-that-flows) lacks: a start, a pace, an end, and the position at every end the receiver reports | step 1, and the trial at the end of step 2 |
| How sound crosses the Body contract, and who runs the receiver's check for a host's device | step 1: an epoch is raised by the brain that holds the output, or by a plugin with the right to cancel |
| The price of the MICA connection and of a checker on a route | step 4 and step 2 |
| How an element tree and a screen are joined under one observation | with the `elements` driver, step 7 |
