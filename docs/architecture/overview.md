# Overview

Governs what Adam is, what it is not, and how it stands to the other projects and contracts.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. What is built is said at the top of each document.

## Current decisions

### The four projects

| Project | Is | Does not |
|---|---|---|
| garam | manages many agents: who they are, what they may do, their work, conversations, people's approvals | run a brain loop, touch a device |
| Adam | one body for one agent: a core that keeps devices, routes events and halts, with brains, connections and checkers as plugins | manage many agents, make computers, hold a key outside the [brain that uses it](boxes.md#keys), train, know garam |
| [MICA](https://github.com/garamsh/mica/blob/dev/docs/architecture/target.md) | makes computers and gives access to them: commands, files, chosen devices, sleep, wake, copy | hold a brain, know what uses it, decide what a user may do beyond asking the policy server |
| sluice | the [door](boxes.md) built into every box we close, a MICA computer or an OS sandbox: allowed hosts, records, and [keys](boxes.md#keys) put in outside the box where no brain holds them; a part of those products, in a repository of its own | stand under everything as a layer, see commands or clicks, stop what a phone or a robot does on its own network |

- Dependencies go one way: garam uses Adam, and Adam uses MICA's published contract. MICA and Adam each include sluice. MICA knows nothing of garam or Adam.
- Each works alone: Adam on one PC with no garam and no MICA, MICA with a person or a script and no Adam.
- No check is required of every action. A [checker](core.md#routes-and-checkers) stands only where the body's spec puts one. No approval is asked by default, also for actions that cannot be taken back.
- Inputs, brains and outputs are plugins on a versioned contract. The body is asynchronous and event driven, and the user turns devices on.

### The four contracts

Each project has one outer contract, for whoever uses it, and one inner contract, for whoever extends it. Between garam, Adam and MICA there are four and no more. sluice's own versioned [interface](boxes.md#a-yes-for-a-write-token), which sluice owns, stands beside them.

| Contract | Owner | Between | Form |
|---|---|---|---|
| Computer | MICA | any client and a MICA computer | HTTP for calls, a session for devices and processes |
| Driver | MICA | MICA and a device's program | declaration in the plugin config, protobuf stream |
| [Body](body-contract.md) | Adam | garam or any host and one body | gRPC with an event stream |
| [Plugin](plugins.md), which the [Link contract](link.md) replaces | Adam | the core and a connection, brain or checker; with it the [kinds of device](devices.md#kinds) | protobuf over a Unix socket, large data by file descriptor |

- The present Computer contract is `specs/sandbox-capabilities` in garam. It moves to MICA and keeps the name `sandbox.garam.sh`, as decided on 2026-12-20. Devices are new capabilities in it, so v1 clients go on working.
- Adam's kinds of device and MICA's devices are defined twice. Adam says what a screen or a pointer is to a brain, whatever stands behind it; MICA says how its own computers are used, by anyone. The price is a second set of messages and a translation ([ADR 0006](adr/0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md)).
- A MICA computer, the PC sandbox, a phone, a robot and another VM each keep their own protocol and are joined to Adam by a [connection](devices.md#connections) plugin that speaks it.

### The shape of one body

- One process per body, so one agent's fault, memory and rights never reach another. A cluster runs it as a Pod, a PC as a process.
- Adam has no operator and no multi-body daemon: starting many bodies is garam's work.
- The core keeps the list of devices, sends each event along its declared route, and halts.
- Connections send observations to the core, and the core passes them to the brain.
- The brain sends actions to the core, and the core passes them to the connection, through a checker where the route has one.
- Results go back to the core from the connection.
- `halt` and `cancel` go from the core to the devices and pass neither brain nor checkers.

## Rationale

- [ADR 0005](adr/0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md): routes and checkers.
- [ADR 0013](adr/0013-no-approval-stands-by-default-also-for-lasting-actions.md): no approval stands by default.
- One contract for everything was rejected: a computer is reached over a network by several clients with tokens, and a plugin is a local child process that its body starts and confines. One contract would carry both sets of needs.
- [ADR 0001](adr/0001-one-body-is-one-process-with-a-core-in-rust.md): one body, one process, and the languages.
- Body and computer are not one repository: MICA serves people and programs that use no AI, and the two have their own release rhythms and security boundaries.
- [ADR 0010](adr/0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md): no training, and what the design covers.
- [ADR 0017](adr/0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md): what v0.1.0 builds of it.
- [ADR 0015](adr/0015-a-brain-that-calls-a-model-api-holds-its-key.md): the brain that calls a model API holds its key.
- [ADR 0016](adr/0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md): what attaches before the contracts settle.
- The owner decided the split of garam, Adam, MICA and sluice, plugins on a versioned contract, event-driven operation, devices the user turns on, MICA not being for AI only, Rust where speed needs it with Go elsewhere, and Adam being for agents with training elsewhere.

## Open questions

- The exact fields of each contract are settled in [step 1](order.md#the-steps), against the fakes.
