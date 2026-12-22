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

Each step ends with something that runs, and garam works after each. garam 0.1.0, codehub and the move to our own service come before implementation starts.

| Step | Work | Ends with | Issues |
|---|---|---|---|
| 0 | This design, its evidence and its records in both repositories; issues rewritten; MICA's rename. No product code | the design readable from the public repositories | none |
| 1 | Contracts: the four definitions and the common kinds, their fakes and conformance suites. The capabilities spec moves to MICA. The licence is chosen here, since others need it to use the suites | the definitions, fakes and suites | [adam#2](https://github.com/garamsh/adam/issues/2), [mica#1371](https://github.com/garamsh/mica/issues/1371) |
| 2 | Adam on one PC: core with device list, routes and halt, an empty brain, a simulated arm with a kind of its own, and the speed benchmark; launcher and PC sandbox connection; the approval checker, off until a spec or an option [turns it on](core.md#lasting-actions); sluice as a part of Adam, with a box for each plugin; an LLM brain; the command line and `memory` | an agent does command-line work on one PC | [adam#3](https://github.com/garamsh/adam/issues/3), [adam#4](https://github.com/garamsh/adam/issues/4), [sluice#51](https://github.com/garamsh/sluice/issues/51), [adam#5](https://github.com/garamsh/adam/issues/5) |
| 3 | MICA's session with `process`, monitor, pointer and keyboard on both VMMs, sleep and wake; tested by its own command line; MICA on one host without Kubernetes, since step 4 joins the two on one PC. `display/v1` stays. Can run beside step 2 | the session tested by MICA's own command line | [mica#1372](https://github.com/garamsh/mica/issues/1372), [mica#1373](https://github.com/garamsh/mica/issues/1373), [mica#1374](https://github.com/garamsh/mica/issues/1374), [mica#1086](https://github.com/garamsh/mica/issues/1086) |
| 4 | Joined: the MICA connection | the same agent works a screen, and the whole path is measured | [adam#6](https://github.com/garamsh/adam/issues/6) |
| 5 | Claude Code and Codex brains, the rules checker, the browser connection. Before garam replaces its adapters, the cluster tests of the plugin wrapper pass | garam can replace its adapters | [adam#7](https://github.com/garamsh/adam/issues/7) |
| 6 | garam moves over: bodies in place of adapters, the screen page onto the session | garam's copies and `display/v1` are deleted | [adam#8](https://github.com/garamsh/adam/issues/8) |
| 7 | Sound and elements, WebSocket with keys in sluice, a voice brain, copies of computers | each of these works | [mica#1375](https://github.com/garamsh/mica/issues/1375), [sluice#52](https://github.com/garamsh/sluice/issues/52), [adam#9](https://github.com/garamsh/adam/issues/9) |
| 8 | Adam v0.1.0 and MICA v0.4.0: conformance as [compatibility](compatibility.md) says, the Wayland compositor as the screen driver's second implementation, restore across a VMM change, upgrade from the release before, documents | the two releases | [mica#1376](https://github.com/garamsh/mica/issues/1376), [adam#10](https://github.com/garamsh/adam/issues/10) |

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
| How sound crosses the Body contract, and who runs the receiver's check for a host's device | step 1: an epoch is raised by the brain that holds the output, or by a plugin with the right to cancel |
| The price of the MICA connection and of a checker on a route | step 4 and step 2 |
| How an element tree and a screen are joined under one observation | with the `elements` driver, step 7 |
