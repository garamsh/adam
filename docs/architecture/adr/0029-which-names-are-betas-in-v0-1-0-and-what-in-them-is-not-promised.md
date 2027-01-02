# ADR 0029: Which names are betas in v0.1.0, and what in them is not promised

> Status: accepted; how long its betas hold is said by [ADR 0030](0030-the-betas-of-v0-1-0-hold-within-v0-1-alone-since-the-next-version-designs-the-contracts-anew.md)
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0014](0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md) gives each contract a beta name in the target release, and [ADR 0016](0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md) makes the trial the condition, which has passed. A beta is held: what would break a caller needs a new name. Two parts of the Plugin contract are in `proto/` already and are [not built in v0.1.0](../order.md#what-v010-builds), or serve only kinds that stay alphas: what a checker and the core say to each other ([ADR 0027](0027-the-core-keeps-an-action-in-memory-until-its-checkers-have-answered-and-each-check-is-whole-in-itself.md)), which nothing runs yet, and the pools of shared memory ([ADR 0026](0026-a-picture-stays-in-shared-memory-and-is-lent-to-one-reader-at-a-time-by-the-core.md)), which only `monitor` uses and only a fake has tried.

### Options rejected

| Option | Why not |
|---|---|
| All of the Plugin contract is promised | the branch that builds checkers changes a field of the spec and a comment of `Check` already. Each such change would need `v1beta2` of the whole contract |
| The messages stay where they are, with a comment that they are not promised | the check in CI holds a package, and it reads no comment. It would refuse the change that the comment allows |
| The Plugin contract stays an alpha until checkers are built | a maker of a connection or a brain needs neither part, and would go without a promise because of them |
| The fields for the two parts are taken out as well | the core, the SDK and the suites of pools are built and tried with them |
| An old name beside each new one for a release | nothing was released, and an alpha has no overlap |

## Decision

1. **Betas are `body`, `plugin`, `core`, `kind`, `launcher`, `text`, `command` and `files`**, each as `v1beta1`. The last three are the common kinds that two devices different in nature have tried.
2. **`tools`, `speaker`, `microphone`, `monitor`, `pointer` and `keyboard` stay `v1alpha1`**, until a second device has tried them.
3. **What is not promised is in an alpha package of its own**: `adam.checker.v1alpha1` with `Check`, `Verdict`, `CheckerSettings` and what a spec says of a checker, and `adam.pool.v1alpha1` with the messages of a pool and `Slot`. Their numbers and their bytes are as before.
4. **A field of a beta whose type is of an alpha package is as little promised as that type.** The check in CI lets its type change, and refuses every other change of it, such as another number.
5. **What could not be taken out is marked "not promised yet" where it stands**: `ROLE_CHECKER`, `REFUSAL_DENIED`, `END_REASON_DENIED` and `UnitRegistered.slot_readers`. A field of the spec that is marked "refused" promises only that it is refused.

## Consequences

- A connection or a brain that names neither package may rely on the betas.
- Checkers and pools change without touching the name of the Plugin contract. When one of the two is promised, its package becomes a beta, and the fields that hold it get the new type under the same number.
- The digest of every common kind changes with the name of `kind.proto`, also of the kinds that stay alphas. Nothing was released, so no peer has an old one.
- A reader of `plugin.proto` looks in two more files for checkers and pools.

## Signs the decision was wrong

- A maker builds on pools or on a checker, and is broken by a release that changed them.
- The two packages are still alphas when 1.0.0 is near, and the Plugin contract cannot become `v1` with fields of an alpha in it.
