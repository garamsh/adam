# ADR 0017: The first version runs the cluster bots on commands and files

> Status: accepted; that the comparison and the move of the present bots are part of v0.1.0 is changed by [ADR 0024](0024-the-comparison-and-the-move-of-the-bots-are-no-part-of-v0-1-0.md), and that the 7 days of a real bot block the release by [ADR 0028](0028-v0-1-0-waits-for-neither-7-days-of-a-bot-nor-an-openpgp-signature.md)
> Date: 2026-12-27

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

The design accepted on 2026-12-22 put everything into Adam v0.1.0: screen, sound, browser, checkers, engines and the move of garam. Nothing would have shown that the brain does its work as well as what it replaces until most of that was built, and v0.1.0 would have waited for MICA v0.5.0. The owner decided on 2026-12-27 to make the first version smaller. The structure of the design, its boundaries and its contracts' owners stay.

### Options rejected

| Option | Why not |
|---|---|
| v0.1.0 with all of the design | the largest risk, whether the LLM brain is good enough, is met last |
| Moving the bots without a comparison | a worse or dearer agent would be found out by its users |
| Leaving out the voice brain and the arm | the contracts would take the shape of an agent that works by commands ([ADR 0016](0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md)) |
| The trial at the end of step 2, as ADR 0016 has it | one bot would wait for a voice brain it does not use |
| Waiting for MICA's session and `process` | commands and files work over what MICA serves today |
| Building checkers, approvals and `memory` now | no approval stands by default ([ADR 0013](0013-no-approval-stands-by-default-also-for-lasting-actions.md)), and the bots keep their notes on their computers today |
| Building Adam only after garam's first release, or holding that release back for Adam | either one would stand still for the other, and nothing in them needs it |
| Leaving new bots on Claude Code until all present ones have moved | each new bot would be one more to move |
| Speed targets that block the first version | a model's own thinking is far longer than the core's loop, and a bot that works by commands does not feel the difference |

## Decision

1. **v0.1.0 runs the cluster bots, by commands and files.** Its order: a small core, the LLM brain, `command`, `files` and the MICA connection run one bot; Claude Code and Adam are compared on the same work; if Adam is about as good or better, the bots move one after another; realtime voice and a robot arm are tried with fake and simulated devices, for the contracts only.
2. **Screen, real sound, robots, the browser, checkers and approvals, `memory`, and the brains for Claude Code and Codex come in the next version.** This narrows what [ADR 0010](0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md) says v0.1.0 has, and item 9 of [ADR 0014](0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md), by which every implementation the design names stays in the target release. Their other decisions stand.
3. **The trial of ADR 0016 is still needed before the contracts settle and before v0.1.0 is released.** Only its place changes: it no longer ends step 2, and no bot waits for it.
4. **A part that v0.1.0 does not build is refused by name** when a spec asks for it.
5. **When the comparison is passed, Adam is the default engine of new cluster bots.** If that is before garam's first release, that release has it; otherwise garam's next version does. The present bots move after that. A new bot that needs a part v0.1.0 does not have, such as a screen, gets a present engine. [Comparison](../comparison.md#moving-the-bots) says when the default is taken back.
6. **Building Adam does not wait for garam's release, and garam's release does not wait for Adam.**
7. **The way a cluster swaps a model's key in at the gateway stays until the last bot on a present engine has moved.** [ADR 0015](0015-a-brain-that-calls-a-model-api-holds-its-key.md) has all cluster bots move in one round and removes it after that. Bots that need a screen now move only in the next version, so it is removed then.
8. **Stability blocks the release and the move of the bots. Speed does not block v0.1.0**; its targets stand and are measured.

## Consequences

- v0.1.0 needs no new MICA release, and the session's `process` replaces today's calls behind the same kinds later.
- The bots run on contracts that may still change. The core, its plugins and garam pin one release and move together until the trial has passed.
- In v0.1.0 a person who works on their own folder has no approval to turn on.
- Bots that need a screen stay where they are until the next version.
- Two ways of running a bot exist in garam for a time, and two ways of giving a model's key.
- garam may release with an Adam that is not released yet as v0.1.0. It then pins one exact build that has passed the stability tests and the comparison.

## Signs the decision was wrong

- The trial forces a change that reaches most of what steps 2 to 5 built.
- Most bots turn out to need a screen, so few can move.
- The comparison passes, and moved bots still go back for their quality.
- A part left for later has to be built anyway to run the first bot.
