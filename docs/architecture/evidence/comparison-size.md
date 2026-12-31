# How many runs the comparison needs

Records the simulation of 2026-12-27 that the size of the [comparison](../comparison.md) rests on, what was read about its model, and the simulation of the [check before long work](#the-check-before-long-work), added on 2027-01-01. It is not kept current.

## Contents

- What was simulated
- The designs side by side
- The chosen design
- The check before long work
- Ten points worse in other shapes
- The correction for skew
- What a smaller budget can tell
- What a run of long work may cost
- The model and its price

## What was simulated

Every share and mean below, unless it says otherwise, is printed by [`bench/judge/simulate.py`](../../../bench/judge/simulate.py), which draws the runs and lets the code that judges, [`rule.py`](../../../bench/judge/rule.py), decide after each block. From `bench/`, `python3 -m judge.simulate --designs chosen --worlds same` prints one row of 10,000 comparisons; without choices it prints all. `--comparisons 40000` was used for the designs `chosen`, `before` and `without-stops`, and `--attempts 2` for the second attempt. The seed is fixed in the code, so the same choices give the same numbers. With 10,000 or 40,000 comparisons a share near 2% is good to about 0.3 or 0.15 points, and one near 90% to about 0.6 or 0.3.

The assumptions start from those of the [earlier simulation](brain-methods.md#how-often-the-rule-for-moving-gives-the-right-answer):

- each task's chance of success for Claude Code is drawn from a beta distribution with mean 0.75 and weight 2; Adam's lies apart from it by a random part of standard deviation 0.1, set so that the mean difference after cutting at 0 and 1 is the stated one;
- the cost of a run is log-normal, with a spread of 0.8 between tasks, 0.35 between runs and 0.2 between the agents on one task, set so that the expected bill has the stated ratio;
- time is drawn like the runs' cost, with the same middle for both agents.

They may be wrong, so these were tried too:

- **wide spread**: 0.2 and not 0.1 between the agents' chances, and 0.4 and not 0.2 between their costs;
- **tasks lost whole**: Adam cannot do some tasks at all, as when it lacks an ability. Half or all of its gap comes from them;
- **nearly always or nearly never**: the beta distribution has weight 0.2, so runs of one task mostly end alike.

Not in it: failures of the place, broken tasks, limits, and pairs that are done again.

**Time** counts all runs, those beside the main run too, at 10 minutes for a run and four at once, so 24 runs an hour. Both are assumptions; the pilot measures the first. A wait between two blocks is not counted. [The longest time](../comparison.md#the-order-of-the-runs) is that of runs that all go to their limits.

"Passes" means that the whole rule holds at one look: success, kinds, both costs, the bound of the cost where the design has one, and time. The shares were printed with one part more, that the middle of the tasks' time ratios is at most 1.5, which [the rule does not have](../comparison.md#rationale); they have not been simulated again without it. With the same middle for both agents that part almost never decides, and without it no share of passes can be lower.

## The designs side by side

Runs and time. The means are main runs, with the time of all runs in brackets:

| Design | Most main runs | All runs with those beside, at most | Expected time of all | Mean: as good | Mean: 5 points worse | Mean: 10 points worse | Mean: 1.2 times the cost |
|---|---|---|---|---|---|---|---|
| the design before: 60 tasks, one look after 8 runs, and 120 runs of Claude Code first | 960 | 1110 | 46 h | 960 (46 h) | 960 (46 h) | 960 (46 h) | 960 (46 h) |
| **chosen**: 60 tasks, looks after 2, 4, 6 and 8 runs | 960 | 990 | 41 h | 523 (23 h) | 652 (28 h) | 437 (19 h) | 592 (26 h) |
| 60 tasks, looks after 2, 4 and 6 | 720 | 750 | 31 h | 464 (21 h) | 516 (23 h) | 368 (17 h) | 491 (22 h) |
| 120 tasks, looks after 1, 2, 3 and 4 | 960 | 990 | 41 h | 487 (22 h) | 646 (28 h) | 434 (19 h) | 551 (24 h) |
| 60 tasks, looks after 2 and 4 | 480 | 510 | 21 h | 374 (17 h) | 371 (17 h) | 296 (14 h) | 343 (16 h) |
| 60 tasks, one look after 2 | 240 | 270 | 11 h | 240 (11 h) | 240 (11 h) | 240 (11 h) | 240 (11 h) |

The design before also asked for at least three days, whatever the runs took.

How often Adam passes at the first attempt:

| Adam in truth | Before | **Chosen** | 2, 4, 6 | 120 tasks | 2, 4 | 2 |
|---|---|---|---|---|---|---|
| as good, same cost | 93% | 89% | 83% | 94% | 70% | 47% |
| 3 points worse | 69% | 58% | 50% | 65% | 39% | 25% |
| 5 points worse | 41% | 31% | 27% | 36% | 21% | 13% |
| 10 points worse | 2.3% | 1.9% | 1.9% | 2.0% | 1.9% | 1.8% |
| 10 points worse, half of it tasks lost whole | 3.7% | 2.1% | 2.4% | 1.9% | 1.9% | 2.1% |
| 10 points worse, all of it tasks lost whole | 3.9% | 1.8% | 2.0% | 1.7% | 2.0% | 2.0% |
| the same, and Claude Code does a task nearly always or nearly never | 5.5% | 1.0% | 1.3% | 1.2% | 1.2% | 1.9% |
| 10 points worse, half of it tasks lost whole, and Claude Code does a task nearly always or nearly never | 4.8% | 2.7% | 2.5% | 1.7% | 2.3% | 2.4% |
| 1.1 times the cost | 45% | 46% | 40% | 55% | 31% | 16% |
| 1.2 times the cost | 1.3% | 1.5% | 1.3% | 1.7% | 1.3% | 1.0% |
| 40 points worse in one kind of five tasks | 15% | 22% | 20% | 25% | 17% | 13% |
| 60 points worse in one kind of five tasks | 0.4% | 2.0% | 2.1% | 1.5% | 2.2% | 2.1% |
| as good, wide spread | 80% | 73% | 68% | 87% | 57% | 40% |
| 10 points worse, wide spread | 2.3% | 1.8% | 1.9% | 2.0% | 1.9% | 2.0% |
| 1.2 times the cost, wide spread | 14% | 6.9% | 6.4% | 11% | 6.0% | 4.6% |

- All designs but the first correct for skew and bound the cost ratio, one-sided, below 1.20.
- The 120 runs of Claude Code alone are gone from every design but the first. The first look reads the same thing, how hard the tasks are, from Claude Code's runs in the main run.
- **Chosen: looks after 2, 4, 6 and 8 runs.** Against the design before, an Adam that is as good passes somewhat less often, and its comparison takes about half the main runs on average. At worst it takes as many.
- Looks after 2, 4 and 6 end sooner at worst, and save few runs on average for the good Adams they lose.
- 120 tasks do better, most of all when the spread is wide. They cost 60 more tasks to make and check. This is the next step if the first main run shows a wide spread.

## The chosen design

| Adam in truth | Passes | Mean main runs | Ends after 240, 480, 720, 960 runs |
|---|---|---|---|
| as good, same cost | 89% | 523 | 31%, 36%, 19%, 15% |
| 3 points worse | 58% | 649 | 19%, 25%, 23%, 33% |
| 5 points worse | 31% | 652 | 19%, 23%, 24%, 33% |
| 10 points worse | 1.9% | 437 | 47%, 32%, 15%, 7% |
| 10 points worse, half of it tasks lost whole | 2.1% | 441 | 47%, 30%, 15%, 8% |
| 10 points worse, all of it tasks lost whole | 1.8% | 443 | 47%, 29%, 15%, 8% |
| the same, and Claude Code does a task nearly always or nearly never | 1.0% | 459 | 46%, 28%, 14%, 11% |
| 10 points worse, half of it tasks lost whole, and Claude Code does a task nearly always or nearly never | 2.7% | 452 | 46%, 29%, 15%, 10% |
| 1.1 times the cost | 46% | 759 | 10%, 19%, 16%, 55% |
| 1.2 times the cost | 1.5% | 592 | 25%, 29%, 19%, 26% |
| 40 points worse in one kind of five tasks | 22% | 754 | 13%, 15%, 16%, 56% |
| 60 points worse in one kind of five tasks | 2.0% | 724 | 14%, 17%, 23%, 46% |
| as good, wide spread | 73% | 589 | 28%, 27%, 17%, 28% |
| 10 points worse, wide spread | 1.8% | 442 | 46%, 31%, 16%, 7% |
| 1.2 times the cost, wide spread | 6.9% | 850 | 7%, 8%, 9%, 76% |
| 15 points worse | 0.0% | 291 | 81%, 17%, 2%, 0% |
| as good, and Claude Code does a task nearly always or nearly never | 98% | 366 | 62%, 28%, 6%, 4% |

- Each look has a level of 0.75% for success and 0.3% for the cost. The early stops are 0, 0.7 and 1.4 standard errors above -10 points for success, and 2, 1.6 and 1.3 above 1.10 for the cost.
- **The bound does not lean on the early stops.** If nobody obeyed them (design `without-stops`), an Adam 10 points worse would pass in 1.9%, one that loses half of the gap in whole tasks in 2.2%, or 2.7% in the worst shape below, and one at 1.2 times the cost in 1.5%.
- An Adam at 1.2 times the cost passes in 6.9% when the spread is wide. No rule here stops that: the ratio over all tasks is a geometric mean, and with a wide spread it lies below the ratio of the bills.

The two attempts, the second with half the level of the first:

| Attempt | Level of the success | Level of the cost | As good passes | 10 points worse passes | 1.2 times the cost passes | The same, wide spread |
|---|---|---|---|---|---|---|
| 1 | 99.250% | 99.700% | 89% | 1.9% | 1.5% | 6.9% |
| 2 | 99.625% | 99.850% | 85% | 1.0% | 1.0% | 4.3% |

- An Adam that is as good fails both in about 2% (10.5% of 15.0%), if the two are independent.
- With a wide spread, one at 1.2 times the cost passes one of the two in up to 11%.

## The check before long work

Added on 2027-01-01 to the [rule](../comparison.md#the-check-before-long-work), after the pilot and because of what it showed ([issue 21](https://github.com/garamsh/adam/issues/21)): its one run of long work cost 0.52 US dollars for Adam and the mean run of other work 0.0062, so long work is most of the money of a block. Adam, the tasks and the limits did not change with it, so the pilot is not done again. The other sections here are of the rule without this check.

The check reads the 55 tasks of other work after their two runs, and only fails: success more than a stated number of standard errors short of -10 points, or cost more than a stated number above 1.10. **The lines are 0 and 1.0**, chosen so that an Adam that is as good passes its first attempt at most 0.5 points less often than without the check.

`simulate.py` judges each comparison both with and without the check, on the same runs. From `bench/`, `python3 -m judge.simulate --designs chosen --attempts 1 2 --comparisons 40000`:

| Adam in truth | Attempt | Passes without the check | Passes | Stopped by the check | Mean main runs |
|---|---|---|---|---|---|
| as good, same cost | 1 | 89.49% | 89.12% | 1.6% | 520 |
| as good, same cost | 2 | 85.02% | 84.68% | 1.8% | 580 |
| as good, wide spread | 1 | 73.42% | 73.25% | 2.0% | 585 |
| 3 points worse | 1 | 58.14% | 57.71% | 6.6% | 638 |
| 5 points worse | 1 | 30.97% | 30.66% | 14.2% | 636 |
| 10 points worse | 1 | 1.90% | 1.89% | 46.0% | 414 |
| 10 points worse | 2 | 1.03% | 1.03% | 45.6% | 418 |
| 10 points worse, half of it tasks lost whole | 1 | 2.08% | 2.07% | 46.2% | 418 |
| the same, and Claude Code does a task nearly always or nearly never | 1 | 2.66% | 2.65% | 44.9% | 431 |
| the same, the second attempt | 2 | 1.99% | 1.99% | 44.3% | 435 |
| 10 points worse, all of it tasks lost whole | 1 | 1.80% | 1.79% | 46.7% | 420 |
| 1.1 times the cost | 1 | 46.00% | 45.05% | 10.4% | 704 |
| 1.2 times the cost | 1 | 1.45% | 1.40% | 59.4% | 449 |
| 1.2 times the cost | 2 | 0.97% | 0.95% | 59.9% | 450 |
| 1.2 times the cost, wide spread | 1 | 6.93% | 6.92% | 19.8% | 763 |
| 40 points worse in one kind of five tasks | 1 | 21.93% | 21.92% | 1.6% | 753 |
| 60 points worse in one kind of five tasks | 1 | 2.04% | 2.04% | 1.7% | 723 |

- No world of the simulation, at either attempt, passes more often with the check: it can only turn a verdict into a fail.
- **A weak kind is not seen by it**: those two rows put the weakness in long work, which the check does not read.

The lines that were weighed, at the first attempt. A separate script counted them on the runs that the command draws; for the chosen line it gave the command's numbers, and another line is tried by setting `before_long` in `rule.py`:

| Success line | Cost line | A good Adam passes less often by | Stops 10 points worse | Stops 1.2 times the cost |
|---|---|---|---|---|
| 0 | 0.75 | 0.47 | 46.1% | 68.5% |
| **0** | **1.0** | **0.37** | 46.0% | 59.4% |
| 0 | 2.0 | 0.32 | 45.9% | 23.8% |
| -0.25 | 0.6 | 0.34 | 39.3% | 73.4% |

- A success line of 0.1 costs a good Adam 0.82 points even with no cost line, so 0 is as high as it goes in round numbers.
- 0.75 for the cost stops more dear Adams and leaves 0.03 points to the limit, which is about the error of the simulation. 1.0 was taken.

## Ten points worse in other shapes

The owner's limits are 2.5% at the first attempt and about 5% over all, and there are two. The last column is the sum of both, taken before rounding:

| Shape of the 10 points | Before, attempt 1 | Attempt 1 | Attempt 2 | Both attempts |
|---|---|---|---|---|
| a little worse in every task, as assumed | 2.3% | 1.9% | 1.0% | 2.9% |
| the same, wide spread | 2.3% | 1.8% | 1.1% | 2.8% |
| half of the gap is tasks lost whole | 3.7% | 2.1% | 1.1% | 3.2% |
| the same, and Claude Code does a task nearly always or nearly never | 4.8% | **2.7%** | 2.0% | **4.7%** |
| all of the gap is tasks lost whole | 3.9% | 1.8% | 1.0% | 2.8% |
| the same, and Claude Code does a task nearly always or nearly never | 5.5% | 1.0% | 0.8% | 1.8% |

- The highest first attempt is 2.7% (2.66%, standard error 0.08) and the highest sum 4.7%, both in the fourth shape. **That first attempt is a little above the limit of 2.5%**; the sum is within its own. The review that found this shape got 2.4% and 1.9% from a separate program.
- In that shape the second attempt passes in three quarters of what the first does, though its level is half. That is why attempts are not left open: the review found 6.9% over four and 9.3% over eight.
- With Student's t alone and a level of 0.9%, as first proposed, a review of the pull request found up to 4.4% at the first attempt and 11.8% over four, in the last shape of the table.
- The correction alone did not do it. At 0.9% a trial with a separate script, 20,000 comparisons for each attempt, gave the third shape 2.5%, 1.5%, 0.8% and 0.5%, so 5.7% over all attempts, which had no end then. The level was therefore lowered to 0.75%.
- Shapes that were not tried may pass more often.

**When the tasks turn out too easy or too hard.** A first look at which Claude Code did fewer than half or more than nine tenths of its runs right asks for other tasks. That throws away blocks in which Claude Code had luck, and so helps a worse Adam. The first change of the tasks is no attempt, the second is. At the first attempt:

| An Adam 10 points worse, when | Asks for other tasks | Passes one comparison | Passes with one change of tasks |
|---|---|---|---|
| Claude Code does 75% in truth | 0% | 1.9% | 1.9% |
| Claude Code does 90% | 46% | 1.5% | 2.2% |
| Claude Code does 92% | 73% | 0.9% | 1.6% |
| Claude Code does 90%, and half of the gap is tasks lost whole | 47% | 1.7% | 2.5% |

**Luck that meets one agent only.** If all of Adam's runs in a block shared a luck of 3 points (standard deviation), an Adam 10 points worse would pass in 3.6%, with 6 points in 9.3%. The spread between tasks does not show such luck, so no bound here pays for it.

## The correction for skew

With t the number of standard errors by which the mean difference lies above -10 points, g the skewness of the differences between tasks, or 0 if it is positive, and n the number of tasks, the judge uses

t + g (1 + 2 t²) / (6 √n) + g² t³ / (27 n)

in place of t. It is the transformation of P. Hall, "On the Removal of Skewness by Transformation", Journal of the Royal Statistical Society B 54 (1992).

- Without its last term it is Johnson's correction, which the review proposed. In that trial the two passed equally often within 0.2 points, in each shape and attempt that was compared.
- The last term makes the result rise with t always. Without it, when a few tasks are lost whole, a better Adam can score lower.
- **It is strict where the agents end alike on nearly all tasks.** If Adam loses half its runs in two to five tasks and every other task ends the same for both, it does not pass, though a count of the lost tasks would let some of these through. Such an Adam goes on to the next block.

## What a smaller budget can tell

The bound of 10 points asks for many runs. With fewer, either a good Adam often fails, or only a larger gap is excluded:

| Most main runs, and what is excluded | Mean runs, as good | As good passes | 5 worse passes | 10 worse passes | 12.5 worse passes | 15 worse passes | 1.2 times the cost passes |
|---|---|---|---|---|---|---|---|
| 480, 10 points | 374 | 70% | 21% | 1.9% | 0.4% | 0.1% | 1.3% |
| 480, 12.5 points | 350 | 84% | 39% | 6.9% | 1.5% | 0.3% | 1.5% |
| 240, 10 points | 240 | 47% | 13% | 1.8% | 0.6% | 0.1% | 1.0% |
| 240, 15 points | 240 | 69% | 36% | 10.0% | 3.8% | 1.3% | 1.4% |

- With at most 480 main runs, the looks are after 2 and 4 runs of each task; with 240 there is one look after 2.
- At 240 runs and 10 points a good Adam fails more often than it passes. What 240 runs can say is that Adam is not 15 points worse.
- The chosen design with money for two blocks only does nearly as well as the design made for 480 runs: an Adam that is as good passes within them in 64% (10,000 comparisons, counted by verdict and look). It can also go on later.

## What a run of long work may cost

An estimate from the prices below, not a measurement: 150 calls of the model, each reading 120,000 tokens from the cache, writing 1,500 to it and answering with 800, cost 0.90 + 0.14 + 0.30, so about 1.34 US dollars. The limit for long work is therefore 2 US dollars. A limit of ten times the middle of the pilot would be 0.20 if the middle is 0.02, and would cut off both agents.

## The model and its price

Read on 2026-12-27:

- OpenRouter lists Claude Haiku 5.5 as `anthropic/claude-haiku-5.5`, with `anthropic/claude-haiku-5.5-20261007` as its dated name, at 0.10 US dollars for a million input tokens, 0.50 for output, 0.01 for tokens read from the cache, 0.125 for tokens written to it for five minutes and 0.20 for an hour. For requests from 100,000 input tokens on it lists five times each of these: [model list](https://openrouter.ai/api/v1/models).
- It listed five providers for the model. A request can go to any of them, unless it names the providers allowed (`only`) or turns off the fallback (`allow_fallbacks`) in its `provider` field, which the Messages API of OpenRouter takes too: [provider selection](https://openrouter.ai/docs/guides/routing/provider-selection).
- Claude Code does not send that field by itself. `CLAUDE_CODE_EXTRA_BODY` holds a JSON object that it merges into its requests, "except on some requests outside the conversation": [variables](https://code.claude.com/docs/en/env-vars). So both agents can send the same limit with each request, and no key or account has to be changed. This is the way chosen.
- In its place, a guardrail of OpenRouter allows only named providers and models for single keys: [guardrails](https://openrouter.ai/docs/guides/features/guardrails). It would be put on the two keys made for the comparison.
- OpenRouter guarantees Claude Code only with Anthropic as the provider: [Claude Code](https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration).
- `FORCE_PROMPT_CACHING_5M` holds Claude Code to writing the cache for five minutes. `CLAUDE_CODE_SUBAGENT_MODEL_FORCE` puts its helpers on one model: [variables](https://code.claude.com/docs/en/env-vars).

Not verified: that OpenRouter obeys the field when Claude Code sends it, and which requests go without it. Nothing was run against a model.

Read on 2026-12-28:

- The OpenRouter account of the comparison's keys allows one provider of the model, and not Anthropic. The same request, sent by hand once each way, was answered 404 with `only` set to `["Anthropic"]`, and 200 with `["google-vertex"]`, with a tool, medium effort and the dated name of the model.
- A pilot begun with Anthropic got 404 for all 45 of its requests. No model had answered any request of the comparison when the provider was changed, and nothing was spent.
- For `google-vertex` OpenRouter lists the price it lists for Anthropic, five times from 100,000 input tokens on too: [endpoints](https://openrouter.ai/api/v1/models/anthropic/claude-haiku-5.5/endpoints).
- The guarantee of Claude Code with Anthropic only, above, therefore does not cover this comparison.
