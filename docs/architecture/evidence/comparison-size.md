# How many runs the comparison needs

Records the simulation of 2026-12-27 that the size of the [comparison](../comparison.md) rests on, and what was read about its model. It is not kept current.

## What was simulated

Every number below is printed by [`bench/judge/simulate.py`](../../../bench/judge/simulate.py), which draws the runs and lets the code that judges, [`rule.py`](../../../bench/judge/rule.py), decide after each block. From `bench/`, `python3 -m judge.simulate --designs chosen --worlds same` prints one row of 10,000 comparisons; without choices it prints all. `--comparisons 40000` was used for the designs `chosen` and `before`, and `--attempts 2 3 4` for the later attempts. The seed is fixed in the code, so the same choices give the same numbers. With 10,000 or 40,000 comparisons a share near 2% is good to about 0.3 or 0.15 points, and one near 90% to about 0.6 or 0.3.

The assumptions are those of the [earlier simulation](brain-methods.md#how-often-the-rule-for-moving-gives-the-right-answer):

- each task's chance of success for Claude Code is drawn from a beta distribution with mean 0.75 and weight 2; Adam's lies apart from it by a random part of standard deviation 0.1, set so that the mean difference after cutting at 0 and 1 is the stated one;
- the cost of a run is log-normal, with a spread of 0.8 between tasks, 0.35 between runs and 0.2 between the agents on one task, set so that the expected bill has the stated ratio;
- time is drawn like the runs' cost, with the same middle for both agents, so the rule for time almost never decides;
- **wide spread** is the case in which these guesses are wrong: 0.2 and not 0.1 between the agents' chances, and 0.4 and not 0.2 between their costs.

Not in it: failures of the place, broken tasks, and pairs that are done again.

**Time** counts all runs, those beside the main run too, at 10 minutes for a run and four at once, so 24 runs an hour. Both are assumptions; the pilot measures the first. The time between two blocks is not counted.

"Passes" means that the whole rule holds at one look: success, kinds, both costs, the bound of the cost where the design has one, and time.

## The designs side by side

Runs and time. The means are main runs, with the time of all runs in brackets:

| Design | Most main runs | All runs with those beside, at most | Longest time | Mean: as good | Mean: 5 points worse | Mean: 10 points worse | Mean: 1.2 times the cost |
|---|---|---|---|---|---|---|---|
| the design before: 60 tasks, one look after 8 runs, and 120 runs of Claude Code first | 960 | 1110 | 46 h | 960 (46 h) | 960 (46 h) | 960 (46 h) | 960 (46 h) |
| **chosen**: 60 tasks, looks after 2, 4, 6 and 8 runs | 960 | 990 | 41 h | 497 (22 h) | 633 (28 h) | 434 (19 h) | 592 (26 h) |
| 60 tasks, looks after 2, 4 and 6 | 720 | 750 | 31 h | 444 (20 h) | 504 (22 h) | 365 (16 h) | 492 (22 h) |
| 120 tasks, looks after 1, 2, 3 and 4 | 960 | 990 | 41 h | 466 (21 h) | 635 (28 h) | 428 (19 h) | 548 (24 h) |
| 60 tasks, looks after 2 and 4 | 480 | 510 | 21 h | 364 (16 h) | 366 (16 h) | 298 (14 h) | 345 (16 h) |
| 60 tasks, one look after 2 | 240 | 270 | 11 h | 240 (11 h) | 240 (11 h) | 240 (11 h) | 240 (11 h) |

The design before also asked for at least three days, whatever the runs took.

How often Adam passes at the first attempt:

| Adam in truth | Before | **Chosen** | 2, 4, 6 | 120 tasks | 2, 4 | 2 |
|---|---|---|---|---|---|---|
| as good, same cost | 93% | 91% | 85% | 95% | 73% | 49% |
| 3 points worse | 68% | 62% | 54% | 68% | 42% | 27% |
| 5 points worse | 41% | 35% | 30% | 39% | 23% | 15% |
| 10 points worse | 2.4% | 2.3% | 2.4% | 2.2% | 2.5% | 2.5% |
| 1.1 times the cost | 45% | 47% | 41% | 56% | 32% | 18% |
| 1.2 times the cost | 1.2% | 1.5% | 1.4% | 1.6% | 1.3% | 1.3% |
| 60 points worse in one kind of five tasks | 0.5% | 2.3% | 2.3% | 1.8% | 2.6% | 2.3% |
| as good, wide spread | 80% | 76% | 71% | 89% | 62% | 44% |
| 10 points worse, wide spread | 2.4% | 2.2% | 2.0% | 2.3% | 2.1% | 2.5% |
| 1.2 times the cost, wide spread | 14% | 7.1% | 6.7% | 11% | 6.5% | 5.0% |

- The 120 runs of Claude Code alone are gone from every design but the first. The first look reads the same thing, how hard the tasks are, from Claude Code's runs in the main run.
- The designs with several looks and the smaller ones also bound the cost ratio, one-sided, below 1.20. Without that, looking often would let a dear Adam pass by luck.
- **Chosen: looks after 2, 4, 6 and 8 runs.** Against the design before, an Adam that is as good passes about as often, and its comparison takes about half the main runs on average. At worst it takes as many.
- Looks after 2, 4 and 6 end sooner at worst, and save few runs on average for the good Adams they lose.
- 120 tasks do a little better, and clearly better when the spread is wide. They cost 60 more tasks to make and check. This is the next step if the first main run shows a wide spread.

## The chosen design

| Adam in truth | Passes | Mean main runs | Ends after 240, 480, 720, 960 runs |
|---|---|---|---|
| as good, same cost | 91% | 497 | 34%, 37%, 17%, 12% |
| 3 points worse | 62% | 624 | 20%, 28%, 23%, 29% |
| 5 points worse | 35% | 633 | 21%, 25%, 24%, 30% |
| 10 points worse | 2.3% | 434 | 47%, 31%, 15%, 6% |
| 1.1 times the cost | 47% | 748 | 11%, 20%, 16%, 53% |
| 1.2 times the cost | 1.5% | 592 | 25%, 29%, 19%, 26% |
| 60 points worse in one kind of five tasks | 2.3% | 726 | 13%, 17%, 24%, 46% |
| as good, wide spread | 76% | 565 | 30%, 28%, 17%, 24% |
| 10 points worse, wide spread | 2.2% | 438 | 46%, 31%, 16%, 7% |
| 1.2 times the cost, wide spread | 7.1% | 849 | 7%, 9%, 9%, 75% |
| 15 points worse | 0.1% | 290 | 81%, 17%, 2%, 0% |

- Each look has a level of 0.9% for success and 0.3% for the cost. The early stops are 0, 0.7 and 1.4 standard errors above -10 points for success, and 2, 1.6 and 1.3 above 1.10 for the cost.
- **The bound does not lean on the early stops.** If nobody obeyed them, an Adam 10 points worse would pass in 2.5% and one at 1.2 times the cost in 1.4%, against 2.3% and 1.5% with them (design `without-stops`, 40,000 comparisons each; a difference this small is chance).
- An Adam 10 points worse passes the design before in 2.4% here and in 2.0% in the earlier simulation. The code of the earlier one is not in the repository, so the reason was not found. All designs here are computed by one code and can be held against each other.

Later attempts, each with half the level of the one before:

| Attempt | Bound of the success | Bound of the cost | As good passes | 10 points worse passes | 1.2 times the cost passes | The same, wide spread |
|---|---|---|---|---|---|---|
| 1 | 99.10% | 99.70% | 91% | 2.3% | 1.5% | 7.1% |
| 2 | 99.55% | 99.85% | 88% | 1.2% | 0.9% | 4.4% |
| 3 | 99.78% | 99.92% | 84% | 0.6% | 0.5% | 2.8% |
| 4 | 99.89% | 99.96% | 77% | 0.3% | 0.3% | 1.5% |

The shares of an Adam 10 points worse add up to 4.5% over these four attempts, and to about 4.8% if each later one goes on halving.

## What a smaller budget can tell

The bound of 10 points asks for many runs. With fewer, either a good Adam often fails, or only a larger gap is excluded:

| Most main runs, and what is excluded | Mean runs, as good | As good passes | 5 worse passes | 10 worse passes | 12.5 worse passes | 15 worse passes | 1.2 times the cost passes |
|---|---|---|---|---|---|---|---|
| 480, 10 points | 364 | 73% | 23% | 2.5% | 0.5% | 0.2% | 1.3% |
| 480, 12.5 points | 343 | 86% | 42% | 7.1% | 1.7% | 0.4% | 1.8% |
| 240, 10 points | 240 | 49% | 15% | 2.5% | 0.7% | 0.1% | 1.3% |
| 240, 15 points | 240 | 70% | 38% | 11% | 4.3% | 1.8% | 1.3% |

- With at most 480 main runs, the looks are after 2 and 4 runs of each task; with 240 there is one look after 2.
- At 240 runs and 10 points the answer is close to a coin's for a good Adam. What 240 runs can say is that Adam is not 15 points worse.
- The chosen design with money for two blocks only does nearly as well as the design made for 480 runs: an Adam that is as good passes within them in 68% (10,000 comparisons, counted by verdict and look). It can also go on later.
- At 480 runs the bound of 10 points finds a good Adam in about three of four cases, and one of 12.5 points in more.

## The model and its price

Read on 2026-12-27:

- OpenRouter lists Claude Haiku 5.5 as `anthropic/claude-haiku-5.5`, at 0.10 US dollars for a million input tokens, 0.50 for output, 0.01 for tokens read from the cache and 0.125 for tokens written to it. For requests from 100,000 input tokens on it lists five times each of these: [model list](https://openrouter.ai/api/v1/models).
- A request can go to any provider that offers the model, unless the request names the providers allowed (`only`) or turns off the fallback (`allow_fallbacks`): [provider selection](https://openrouter.ai/docs/guides/routing/provider-selection).
- Claude Code does not send that part of a request. Its guide names two ways: a preset that puts Anthropic first and may keep others behind it, or a setting that allows only Anthropic. It guarantees Claude Code only with Anthropic as the provider: [Claude Code](https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration).

Not verified: whether a preset can also turn the fallback off for Claude Code. Nothing was run against a model.
