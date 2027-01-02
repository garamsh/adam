# Architecture

Current architecture of the system and the decisions behind it. This file is the index; workers read it before touching code, the PM keeps it honest.

## Structure

- **Responsibility documents** (one `.md` per domain or concern, e.g. `memory.md`, `gateway.md`) — the single source of truth for how the system is shaped *now*. To know the current state, read only these.
- **`adr/`** — the record of individual decisions: direction taken, context, rejected alternatives.
- **`evidence/`** — dated reports that a decision rests on. They are not kept current.
- **`structures/`** — one file per candidate architecture, read side by side at bootstrap to choose the shape the system takes. These are input to that decision and not a record of it: the choice is recorded as an ADR carrying the chosen file's `docs/architecture/structures/` §Signs the choice was wrong, that file's `docs/architecture/structures/` §Boundaries and dependency direction becomes `structure.md` (rules 6 and 7) beside `docs/architecture/README.md` §Shape rules every project carries, and bootstrap deletes this folder once both have landed, or, in a project that writes no `structure.md`, without waiting for them.

## Rules

1. **Responsibility document skeleton**: current decisions (consolidated) / rationale summary with links to the relevant ADRs / open questions. Do not copy ADR content — synthesize the present state.
2. **ADRs are append-only.** Once merged, the body is frozen. Exceptions: updating the status field (`accepted` → `superseded by ADR-XXXX`), fixing typos or broken links, and appending a dated entry under `## Errata` when the decision stands but a fact supporting it was wrong — the erratum names what falsified it, and the original text stays intact. A changed decision means a new ADR that supersedes the old one — never an edit. An ADR number is never reused or renumbered. An ADR whose subject was removed is not deleted: its status changes, under the status-field exception above, to `retired by PR #N: <reason>`, naming the pull request that removed the subject and why. A deleted or renumbered ADR breaks every citation of it, in this repository and in others.
3. **Decisions land in pairs.** A PR that adds or supersedes an ADR must update the affected responsibility documents in the same PR. A PR with only one of the two is rejected — the final state must always live in the responsibility documents.
4. Keep this index current: every responsibility document and every ADR is listed here. `structures/` is not — bootstrap deletes it, and an entry for a file that is about to go leaves the index wrong. An ADR covers a decision that changes a project rule — a settled choice that does not affect the rules does not earn one. A retired ADR stays listed, marked retired. A project that already deleted ADRs restores nothing: it lists each deleted number as removed, with the reason, so the number stays visibly taken.
5. **Every domain or concern has a responsibility document.** The PR that introduces one adds its document; the PR that removes one deletes it. A system with no code yet has no more than `structure.md` (rule 6), and that is the correct state, with one case beside it: an accepted design may be written before its code, if every such document says at its top that nothing of it is built. The pull request that builds a part removes that line for it.
6. **Structural rules live in `structure.md`.** The shape chosen at bootstrap imposes rules — what the unit is, what may reference what, when a new one is earned — and they belong in the responsibility document for that concern, where a reviewer cites one by line and a correction is an ordinary edit. Not the ADR: rule 2 freezes that body, so superseding the choice of shape would be the price of fixing a rule's wording.
7. **A point the structural rules leave to the project is settled in an ADR** — the one recording the shape where the question is met at bootstrap, a later one where it is met later. Which side is taken decides what counts as a defect, so it is a decision under rule 4, and the ADR still holds the record after bootstrap. Nothing obliges a project to settle a question it has not met: until then the point waits under `structure.md`'s open questions, where it binds nothing, and moves into that document's current decisions when the project takes a side.
8. **Structural rules yield only to what a framework imposes.** Where `structure.md` and a convention file decide the same case differently, `structure.md` governs, unless the stack-specific file that applies decides it as its framework imposes it — the alternative fails to build or run, so the project cannot restate it. A stack file's spelling of a structural rule is not that: the rule it spells is `structure.md`'s. The shape chosen at bootstrap is this project's own refinement of what a stack-neutral file states for every project. A project with no `structure.md` meets no such conflict, and this rule asks nothing of it.

## Shape rules every project carries

Structural rules that read the same whatever the unit is, so no candidate under `structures/` states them. Like that folder, this section is input to `structure.md` and not a record of it: a project that takes it in from the template, at bootstrap or later, copies every bullet into `structure.md` beside the chosen shape's `docs/architecture/structures/` §Boundaries and dependency direction, where they live under rule 6, and deletes this section once `structure.md` carries them. Such a project with no `structure.md` has nowhere to copy them: it copies nothing and deletes this section.

- **The application has one composition site.** It is the one place that constructs concrete implementations, and it decides which implementation each declared abstraction receives.
- **Every other unit receives what it depends on and constructs none of it**, whatever the shape makes the unit — a domain, a layer, or an adapter.
- **The composition site stays thin.** It constructs and passes; it decides nothing else.

## Index

The design of Adam is accepted. The contracts are defined in `contract/proto/`. The next version replaces the Plugin contract by [link.md](link.md). What is built is said at the top of each document. v0.1.0 builds [a part of it](order.md#what-v010-builds).

Responsibility documents:

- [overview.md](overview.md): the four projects and four contracts, what Adam does and does not do.
- [core.md](core.md): events, delivery classes, time, actions, routes and checkers, approvals, the journal, stop.
- [link.md](link.md): the contract that replaces the Plugin contract: words, holding, loss and return, ways, frames.
- [sizes.md](sizes.md): a PC, a small Linux board and a chip, the two crates of the core, the limits that CI holds.
- [moving.md](moving.md): motors and robots: who closes which loop, how fast values pass, what stops a thing when its program dies.
- [devices.md](devices.md): connections, registration, numbers, kinds and device limits.
- [plugins.md](plugins.md): roles, the launcher, brains, memory, languages.
- [body-contract.md](body-contract.md): the contract between a host and a body, and the adapters at its edge.
- [computers.md](computers.md): the MICA connection, the PC sandbox, the two kinds of computer and identity.
- [boxes.md](boxes.md): boxes and their door, keys, what is not in a box.
- [failure.md](failure.md): sleep, wake and failure, and the stability tests that block a release.
- [brain.md](brain.md): how the LLM brain works: long conversations, edits, retries, tools, resuming, tool servers.
- [voice.md](voice.md): how the voice brain works: hearing, speaking, falling silent, what it keeps.
- [comparison.md](comparison.md): how Adam is compared with Claude Code, and when a bot may move.
- [speed.md](speed.md): targets, what was measured, how it is measured.
- [compatibility.md](compatibility.md): what attaches later and how the contracts change.
- [order.md](order.md): what v0.1.0 builds, what moves from where, the steps, what blocks a release, the trial before the contracts settle, open points.
- [release.md](release.md): what a release holds, how it is packed and the notices of what it links.

ADRs:

- [0001](adr/0001-one-body-is-one-process-with-a-core-in-rust.md): one body is one process, with a core in Rust.
- [0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md): a plugin is a process speaking protobuf over a Unix socket.
- [0003](adr/0003-one-brain-holds-a-device.md): one brain holds a device.
- [0004](adr/0004-events-are-delivered-by-class-and-time-comes-from-the-body.md): events are delivered by class, and time comes from the body.
- [0005](adr/0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md): a checker stands on a route, and no check is required of every action. Its default for the approval checker is superseded by 0013.
- [0006](adr/0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md): devices register by kind, a connection translates, and numbers live for one run.
- [0007](adr/0007-an-engine-that-acts-by-itself-runs-behind-a-brain-plugin-outside-every-route.md): an engine that acts by itself runs behind a brain plugin, outside every route.
- [0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md): the Body contract is gRPC with an event stream.
- [0009](adr/0009-long-term-memory-is-a-device-of-the-body.md): long-term memory is a device of the body.
- [0010](adr/0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md): Adam trains nothing, and v0.1.0 covers a PC agent.
- [0011](adr/0011-a-device-kind-is-a-package-with-a-suite-proven-on-two-devices.md): a device kind is a package with a suite, proven on two devices that differ in nature.
- [0012](adr/0012-sluice-is-the-door-of-each-box-we-close.md): sluice is the door of each box we close.
- [0013](adr/0013-no-approval-stands-by-default-also-for-lasting-actions.md): no approval stands by default, also for lasting actions.
- [0014](adr/0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md): a contract's name carries its stage, and the target called v1.0.0 is Adam v0.1.0.
- [0015](adr/0015-a-brain-that-calls-a-model-api-holds-its-key.md): a brain that calls a model API holds its key. It supersedes 0012 for such a key.
- [0016](adr/0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md): the contracts settle only after an LLM, a realtime voice API and a simulated arm attach.
- [0017](adr/0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md): the first version runs the cluster bots on commands and files. It narrows 0010 and 0014 and moves the trial of 0016.
- [0018](adr/0018-an-action-that-is-not-safe-to-repeat-is-written-down-before-it-is-sent.md): an action that is not safe to repeat is written down before it is sent. It widens the journal of 0005.
- [0019](adr/0019-on-a-pc-each-body-has-a-sluice-of-its-own.md): on a PC each body has a sluice of its own. It supersedes 0012 for a PC.
- [0020](adr/0020-the-deb-gives-the-boxes-a-bubblewrap-and-an-apparmor-profile-of-their-own.md): the `.deb` gives the boxes a bubblewrap and an AppArmor profile of their own.
- [0021](adr/0021-an-output-that-flows-is-one-action-that-takes-pieces.md): an output that flows is one action that takes pieces.
- [0022](adr/0022-a-host-attaches-its-devices-as-a-connection-over-two-calls.md): a host attaches its devices as a connection, over two calls.
- [0023](adr/0023-a-route-leads-to-a-seat-and-the-spec-hands-it-to-another-brain.md): a route leads to a seat, and the spec hands it to another brain.
- [0024](adr/0024-the-comparison-and-the-move-of-the-bots-are-no-part-of-v0-1-0.md): the comparison and the move of the present bots are no part of v0.1.0. It changes 0017 in that.
- [0025](adr/0025-forgetting-a-conversation-begins-with-one-write-and-ends-when-nothing-of-it-is-on-a-disk.md): forgetting a conversation begins with one write and ends when nothing of it is on a disk.
- [0026](adr/0026-a-picture-stays-in-shared-memory-and-is-lent-to-one-reader-at-a-time-by-the-core.md): a picture stays in shared memory and is lent by the core, one at a time to each reader.
- [0027](adr/0027-the-core-keeps-an-action-in-memory-until-its-checkers-have-answered-and-each-check-is-whole-in-itself.md): the core keeps an action in memory until its checkers have answered, and each check is whole in itself.
- [0028](adr/0028-v0-1-0-waits-for-neither-7-days-of-a-bot-nor-an-openpgp-signature.md): v0.1.0 waits for neither 7 days of a bot nor an OpenPGP signature, and its long run takes hours. It changes 0017 and 0024 in that.
- [0029](adr/0029-which-names-are-betas-in-v0-1-0-and-what-in-them-is-not-promised.md): which names are betas in v0.1.0, and what in them is not promised.
- [0030](adr/0030-the-betas-of-v0-1-0-hold-within-v0-1-alone-since-the-next-version-designs-the-contracts-anew.md): the betas of v0.1.0 hold within v0.1 alone, since the next version designs the contracts anew. It changes 0014 in that.
- [0031](adr/0031-the-core-knows-no-kind-and-a-part-says-only-what-it-gives-and-what-it-uses.md): the core knows no kind, and a part says only what it gives and what it uses. It replaces the seats of 0023 and `propose` of 0003.
- [0032](adr/0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md): one contract of words goes over every way, and replaces the Plugin contract. It changes 0002, 0006, 0008, 0018 and 0021 in that.
- [0033](adr/0033-an-action-that-never-started-is-told-apart-and-what-moves-needs-a-guard.md): an action that never started is told apart, and what moves needs a guard.
- [0034](adr/0034-the-core-is-split-into-deciding-and-running-and-on-a-small-board-all-parts-are-one-program.md): the core is split into deciding and running, and on a small board all parts are one program. It changes 0001 in that.
- [0036](adr/0036-neither-the-long-run-nor-the-days-of-a-bot-block-a-release.md): neither the long run nor the days of a bot block a release. It changes 0028 in that.
- [0038](adr/0038-the-core-says-what-a-part-uses-and-is-not-there-and-the-brain-waits-for-it-once.md): the core says what a part uses and is not there, and the brain waits for it once.
- [0039](adr/0039-the-stability-run-follows-each-release-candidate-and-release.md): the stability run follows each release candidate and release. It changes 0036 in that.

Evidence, the reports the design rests on. They record what was known on their date and are not kept current:

- [evidence/fast-path.md](evidence/fast-path.md): measurements of the inner path, with raw results.
- [evidence/link-prototype.md](evidence/link-prototype.md): size, delay, and kills of a prototype of the Link contract.
- [evidence/prior-art.md](evidence/prior-art.md): existing contracts and their sources.
- [evidence/garam-code-map.md](evidence/garam-code-map.md): what in garam belongs to Adam or MICA.
- [evidence/brain-needs.md](evidence/brain-needs.md): what a brain that is not an LLM asks of the contract.
- [evidence/brain-methods.md](evidence/brain-methods.md): how public coding agents work, and the first simulation of the rule for moving.
- [evidence/seatbelt.md](evidence/seatbelt.md): what Seatbelt closes on macOS, and what a box there does not have.
- [evidence/comparison-size.md](evidence/comparison-size.md): how many runs the comparison needs, from simulation.
