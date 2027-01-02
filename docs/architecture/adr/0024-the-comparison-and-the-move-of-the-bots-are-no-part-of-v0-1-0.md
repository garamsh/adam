# ADR 0024: The comparison and the move of the bots are no part of v0.1.0

> Status: accepted; what its one bot has to show before the release is changed by [ADR 0028](0028-v0-1-0-waits-for-neither-7-days-of-a-bot-nor-an-openpgp-signature.md)
> Date: 2027-01-01

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0017](0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md) put into v0.1.0 one bot on Adam, the comparison with Claude Code, and then the move of the present bots. The comparison's tasks, runner and judge are built and its pilot has been run. Its main run costs money that the owner sets, and on 2027-01-01 the owner decided not to make it now.

| Option | Why not |
|---|---|
| v0.1.0 waits for the main run | the release would wait for a date that is not set |
| Moving the bots without the comparison | a worse or dearer agent would be found out by its users, as ADR 0017 says |
| Removing the comparison | what is built can be used when the owner sets a budget |

## Decision

v0.1.0 runs one cluster bot on Adam. The comparison and the move of the present bots belong to the next version; the other bots still move only after the comparison is passed, and its rule and code stay as they are, with nothing more prepared until the owner sets a budget.

## Consequences

- v0.1.0 can be released with no run that costs money for the comparison.
- v0.1.0 is released without knowing whether Adam does the work about as well as Claude Code, or for about the same money.
- New cluster bots keep a present engine for longer, and two ways of running a bot stay in garam for longer.
- Adam, Claude Code and the model go on changing while the code of the comparison does not, so it may need mending before the main run.

## Signs the decision was wrong

- The one bot of step 3 goes back to Claude Code for the quality or the cost of its work, which the comparison would have shown before the release.
- No budget is set, and the present engines are kept with no end in sight.
- The code of the comparison has to be largely rebuilt before it can run.
