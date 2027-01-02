# ADR 0039: The stability run follows each release candidate and release

> Status: accepted
> Date: 2027-01-03

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0036](0036-neither-the-long-run-nor-the-days-of-a-bot-block-a-release.md) made the long run follow each release that is no `-dev` and no `-rc`. The full numbers of the other rows were run only when somebody started them.

- A test that has to be started by hand does not get run.
- A `-rc` comes before its release, so what its run finds can be mended before the release.
- A `-dev` version comes often, and its run would take the runners that pull requests wait for.

| Option | Why not |
|---|---|
| The full numbers stay started by hand | they are then not run |
| Each row in a job of its own, all at once | they take the runners that the checks of pull requests wait for |
| The release waits for them | each release waits hours for a finding that the next version can act on |

## Decision

1. **The long run and the other rows with their full numbers run by themselves** on the tag of each `-rc` and each final version, after it has published, and of no `-dev` one.
2. **They run one after the other**, the long run first.
3. **Nothing waits for them.** A run that does not pass opens one issue for its version.

It changes ADR 0036 in that the long run follows a `-rc` too, and the other rows follow with it. The rest of ADR 0036 stands.

## Consequences

- A release may be made before the run of its `-rc` has ended.
- One runner is taken for hours after each `-rc` and each release.

## Signs the decision was wrong

- The run takes longer than a job may, and ends without a result.
- The issues it opens are for faults of the runner and not of Adam.
