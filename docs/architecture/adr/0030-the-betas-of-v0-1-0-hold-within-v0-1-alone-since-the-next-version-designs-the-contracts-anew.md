# ADR 0030: The betas of v0.1.0 hold within v0.1 alone, since the next version designs the contracts anew

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0014](0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md) promises that an old beta name works beside its successor for one minor release, and [ADR 0029](0029-which-names-are-betas-in-v0-1-0-and-what-in-them-is-not-promised.md) names the betas of v0.1.0. On 2027-01-02, before v0.1.0 was tagged, it was decided that the next version designs the contracts anew, so that small boards and chips can use them too.

### Options rejected

| Option | Why not |
|---|---|
| v0.1.0 waits for the new contracts | its contracts are built and tried, and a PC and a cluster can use them now |
| The names of v0.1.0 are alphas | within v0.1 they do not break, which an alpha does not say |
| The old names work beside the new ones for one minor release | the new contracts would be served twice, and the old design would bound what the next version can do |

## Decision

1. **Within v0.1, that is v0.1.0 and its patch releases, nothing that would break a caller changes in a beta name.**
2. **The next version may drop a name of v0.1.0 with no old name beside it.**
3. **The old name beside a new one for one minor release is promised from the new contracts on.**
4. **A caller of v0.1 pins the exact release.**

## Consequences

- Who writes a host or a plugin against v0.1.0 may have to write it again for the next version.
- The breaking-change check in CI holds the beta names, so the next version has to change what the check is held against.

## Signs the decision was wrong

- The next version comes with the contracts of v0.1.0 unchanged.
- Callers stay on v0.1 because the move to the new contracts costs too much.
