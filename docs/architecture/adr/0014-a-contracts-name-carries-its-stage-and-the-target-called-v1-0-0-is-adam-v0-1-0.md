# ADR 0014: A contract's name carries its stage, and the target called v1.0.0 is Adam v0.1.0

> Status: accepted; "MICA v0.4.0" in it means MICA v0.5.0 ([order](../order.md#the-steps)); a condition is added to item 2 by [ADR 0016](0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md); item 9 is narrowed by [ADR 0017](0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md); item 4 does not hold for the betas of Adam v0.1.0 ([ADR 0030](0030-the-betas-of-v0-1-0-hold-within-v0-1-alone-since-the-next-version-designs-the-contracts-anew.md))
> Date: 2026-12-23

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

The design accepted on 2026-12-22 called its target v1.0.0. On 2026-12-23 the owner renamed it: it is Adam v0.1.0, and MICA v1.0.0 is MICA v0.4.0. 1.0.0 comes later, once our own service has run on these releases for some time and the contracts have settled. The design, its steps and their order do not change. A release numbered 0.x promises no stable contract by its number, so what a caller may rely on has to be said, and garam's connector already relies on `node-api/v1`, `suspend-memory/v1`, `claim-volume/v1` and others of sandbox-capabilities.

## Decision

1. **"v1.0.0" in ADRs 0001 to 0013, dated 2026-12-22, means Adam v0.1.0**, and in MICA's ADRs 0213 to 0219 it means MICA v0.4.0.
2. **Names carry the stage.** A new contract, capability or kind begins as `v1alpha1`, becomes `v1beta1` in the target release and `v1` in 1.0.0. MICA's session is `session/v1alpha1` while it is built and `session/v1beta1` in MICA v0.4.0. The same holds for the packages of the Driver, Computer, Body and Plugin contracts and for the common kinds.
3. **Alpha** may change or go in any release, with no overlap. Both sides pin the exact release. A kind without two devices that differ in nature stays an alpha, in the target release too.
4. **Beta, from the target release through 0.x**: what would break a caller gets a new name (`v1beta2`), and the old name works beside it for one minor release. The release notes name each such change and what a caller does.
5. **Within one beta or `v1` name** only what the compatibility rules call compatible changes, so the breaking-change check in CI blocks a break there, and for alpha names runs and reports without blocking, which narrows the rule of [ADR 0011](0011-a-device-kind-is-a-package-with-a-suite-proven-on-two-devices.md) that CI holds the minors of a major compatible.
6. **1.0.0**: contracts proven in use become `v1`, and their last beta names work beside them for two minor releases. From then on a new version stands beside the old for two minor releases. A contract not yet proven stays a beta and says so.
7. **What is `v1` today keeps its name and its promise**: the capabilities garam's connector uses now and the others of sandbox-capabilities. The objects of `sandbox.garam.sh` keep their names and their promise too. `display/v1` still ends as the design says, after garam's screen page has moved.
8. **An upgrade in 0.x is from the minor release before**, as MICA's [cluster-upgrade.md](https://github.com/garamsh/mica/blob/dev/docs/operations/cluster-upgrade.md) says, and files in volumes are kept. That the memory of a suspended computer outlives an upgrade is not promised; it is [mica#1364](https://github.com/garamsh/mica/issues/1364).
9. **The implementations and callers the design names stay in the target releases**, the second Driver implementation of step 8 among them. The rule of [interfaces.md](../../convention/interfaces.md), "The first stable version (v1 under semver) needs two production implementations that pass the conformance test", belongs to 1.0.0.

## Consequences

- A caller reads a contract's stage from its name.
- Until 1.0.0, a caller of a beta has one minor release to move off a name that is replaced.
- A common kind proven on two devices is a beta in Adam v0.1.0, not a `v1`.
- The promise of two minor releases of overlap starts at 1.0.0.

## Signs the decision was wrong

- Callers stay on an alpha name because the beta comes too late for them, and each release breaks them.
- One minor release of overlap is too short for a caller to move off a beta name.
- 1.0.0 does not come because no contract is ever called proven.
