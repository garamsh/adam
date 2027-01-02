# ADR 0036: Neither the long run nor the days of a bot block a release

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0028](0028-v0-1-0-waits-for-neither-7-days-of-a-bot-nor-an-openpgp-signature.md) made the long run take hours and left it a condition of the release, and it put the 7 days of the real bot after v0.1.0.

- The short rows find faults: each does one thing to a body and says what has to hold.
- The long run finds only what grows slowly, and the next version can mend that.

| Option | Why not |
|---|---|
| The long run stays a condition of each release | each release waits hours for a finding that the next version can act on |
| The long run is dropped | nothing would then show what grows |

## Decision

1. **Neither the long run nor the days of a bot block a release**, of any version.
2. **The long run runs by itself after a release** that is no `-dev` and no `-rc`, on its tag, and opens one issue for that version when it does not pass.

It changes ADR 0028 in that the long run no longer blocks v0.1.0. The rest of ADR 0028 stands.

## Consequences

- A release is made once the short rows pass.
- A version can be published that grows without end, and the people who use it have that until the next one.

## Signs the decision was wrong

- A released version fills its disk or its memory before the next one is out.
- The issues that the long run opens stay open over several versions.
