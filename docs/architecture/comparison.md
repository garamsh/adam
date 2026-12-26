# Comparison

Governs how Adam is compared with Claude Code on the same work, when a cluster bot may move to Adam, and which engine new bots get.

This is the accepted design of Adam. [Order](order.md#the-steps) says when the comparison is run. Nothing described here is built or run.

## Contents

- The question
- The tasks
- What counts as right
- What is measured
- The same conditions
- The order of the runs
- The rule
- Moving the bots
- Rationale
- Open questions

## The question

Does Adam, with the same model, do the work of a command-line bot about as well as Claude Code, for about the same money? The rule, the tasks and the code that judges are fixed in this repository, by one commit, [before the first run](#the-order-of-the-runs) of any kind.

## The tasks

Sixty scored tasks. Each is a folder in the [Harbor task format](evidence/brain-methods.md#comparing-agents): an instruction, an environment, a solution and a test.

| Kind | Tasks | Example |
|---|---|---|
| Mend a fault | 10 | a public project at an old commit, with a fault that was mended later |
| Add a small feature | 10 | the same, with a feature that was added later |
| Command-line and system work | 15 | from Terminal-Bench 2.0: build, set up, repair, convert |
| Change many files | 5 | rename an interface and all its uses |
| Documents and settings | 5 | bring a document in line with the code, change a CI file |
| Long work | 5 | needs more than one model window, with a rule in the first lines that holds to the end |
| Broken off and resumed | 5 | the agent is [killed once](#the-same-conditions) in the middle and started again |
| Tool server | 5 | read from and write to a fake server, among 200 tools |

How a task is chosen:

- It is like work the bots do. The shares above are a first guess. They are set by counting the kinds of the bots' last 200 finished pieces of work; only the counts are used, never the texts.
- It is public, with a licence that lets us use it. It holds no secret, no private code and no personal data, and nothing of our service.
- It has one clear end state that a program can check.
- A person who knows the field needs from 5 minutes to 2 hours. How hard it is for an agent is found by [runs of Claude Code alone](#the-order-of-the-runs).
- Languages: Go, Python, TypeScript, Rust and shell, none above a third.

Two more tasks of each kind, 16, are a reserve, in an order fixed with the rest. Fifteen more tasks of the same kinds are for practice. The brain's prompt and numbers are changed on those only. Nobody tunes on the scored ones.

## What counts as right

- **A program decides, from the end state.** The task's own tests run after the agent has stopped, in a fresh copy of its result. The agent never sees them.
- Some tasks ask for something that runs, such as a service, and a copy would not have it. Each such task is marked beforehand; its tests run in the same computer after the agent's own processes have ended, and its instruction says that the service has to go on after that.
- Right means all of: the new tests pass, the tests that passed before still pass, and no file that the task put out of bounds has changed.
- Every task is checked before use: its solution passes five times out of five, and doing nothing fails five times out of five.
- No model judges, and no person does. A person may read the runs to explain a result, but takes no task out, and what is read there is not used to change the brain.
- **A broken task is found by a program, by signs fixed beforehand.** After the main run each of the 60 is checked again as before use: its solution five times, doing nothing five times. A task that no longer passes this check is broken for both agents. The result is worked out with the broken tasks and without them, both are published, and the [rule](#the-rule) has to be passed in both.
- Out of time, out of money, a crash or a hang of the agent is a failure of the agent.
- A failure of the place (the computer did not start, the model's API was down for all) is run again for both agents. The program that judges knows the signs. If more than 5% of the runs fail so, all of the main run is done again; the program says so before it shows any success or cost, and the attempt counts as not made.

## What is measured

| Measure | How |
|---|---|
| Success rate | right runs / all runs, each task with the same weight |
| Cost ratio of a task | the mean cost of Adam's 8 runs of the task / the mean cost of Claude Code's 8. Failed runs are in it, with all they spent; one stopped at a limit counts what it had spent by then |
| Cost ratio over all tasks | the geometric mean of the 60 ratios, so that no dear task outweighs the others |
| Cost for each task done | the cost of all runs, failed ones too / the number of right runs |
| Time | from the instruction to the agent's last answer; for each task the middle value of its runs |
| To explain a difference | model calls, tokens of each sort, share read from the cache, summaries, retries, tool errors |

- **Cost comes from tokens and one price table**, the provider's public one of the day, the same for both agents. The tokens are the four sorts the API reports: input, written to the cache, read from it, and output. Every call counts, also a helper model's.
- **Both run with an API key, never with a subscription login.** Each agent has a key of its own, and the sum is checked against the provider's usage report. A gap above 2% is explained before the result counts.
- A failed run that gave up early is cheap, and would make an agent look cheap in the first two. Cost for each task done catches that, so there is a rule for both.
- A run that spent nothing for a fault of the agent counts as nothing. If all 8 runs of an agent on a task did, the ratio of the task is taken as 1, and the 8 failures stand.
- The cost Claude Code states itself is noted and not used: it is an [estimate](evidence/brain-methods.md#comparing-agents).

## The same conditions

- **Model:** the same exact model id, effort, largest answer and window. No other model as a fallback, no fast mode.
- **Claude Code** as a bot runs it: one exact version, in a clean home, its usual tools and prompt, without a person's settings, memory or plugins. Updates are off. It runs with `claude -p` in the mode `bypassPermissions`, as a user who is not root, so that it never waits for a yes. Adam has no approval by default, so neither is asked.
- **Adam:** one commit of this repository, with the LLM brain and the MICA connection.
- **Place:** a new MICA computer for each run, from the same image, with the same CPU, memory and disk. Memory has a guaranteed amount and a hard limit three times as high.
- **Where each runs:** Claude Code inside the computer, Adam's brain outside, as each will be used. The key is in no computer: the door puts Claude Code's in ([engines](plugins.md#engines-that-act-by-themselves)).
- **Network:** the same allowed hosts, which are package mirrors only. Web search and fetching are off for both.
- **Text:** the same instruction, word for word, and the same file of house rules.
- **Limits:** the same for both on each task, worked out from the [runs of Claude Code alone](#the-order-of-the-runs).
- **Killing and starting again**, for the tasks of that kind: the agent's own processes get `SIGKILL` once, at the moment a mark appears that the task fixes, such as the first run of its test command. If the mark has not appeared at a third of the time limit, they get it then. Commands the agent had started are left alone. After 10 s the agent is started again, with no new instruction: Claude Code with `--resume`, the id of its session and `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, Adam by starting its body.
- **Order:** the two agents run a task at the same hour, in random order, over at least three days. At most four runs at once on a machine.

## The order of the runs

Five stages:

1. **The commit that fixes everything**: the 60 tasks, the reserve and the practice tasks, the numbers of the rule, the formulas below and the code that judges. Before it, the code is tried with a fake model only. The owner can change the numbers until this commit and not after it.
2. **Pilot, on the practice tasks only**: 15 tasks, 4 runs for each agent, 120 runs. It shows that the place works, gives Adam's cost, and measures how far the cost ratios lie apart, which decides between the [two cost rules](#the-rule).
3. **Claude Code alone on the 60 scored tasks**, 2 runs each, 120 runs. They set the limits and show how hard the tasks are. They are used for nothing else and are not in the result.
4. The owner sets the budget, from stages 2 and 3.
5. **Main run**: 60 tasks, 8 runs for each agent, 960 runs.

What follows from the runs of stage 3, by the code of stage 1:

- **Time limit** of a task: three times the longer of its two runs, and at least 10 minutes. **Cost limit**: three times the dearer of the two, and at least the middle of all 120 costs. In stage 3 itself a run may take 4 hours and ten times the middle cost of Claude Code's pilot runs.
- **A task is replaced** by the next one of its kind in the reserve when one of its two runs met that limit. If Claude Code failed both runs of more than 10 tasks, or passed both runs of more than 45, tasks of that group are drawn by lot and replaced until the number is met. The lot's seed is in the commit.
- A replacement gets its two runs as well. If the reserve of a kind is used up, the comparison is not begun, and new tasks need a new commit and a new stage 3.
- We expect no lot: with the guesses of our [simulation](evidence/brain-methods.md#how-often-the-rule-for-moving-gives-the-right-answer) about 7 or 8 tasks fail both runs and 37 or 38 pass both.

If the code or a task turns out to be wrong during stage 2 or 3, it is mended by a new commit that says why, and stages 2 and 3 are done again. After the first run of stage 5 nothing is changed.

**Chance.** Runs of one task are alike, so the task is the unit: for each task the difference of the two success rates, then the mean of these, with a one-sided lower bound from the spread between tasks (t with 59 degrees of freedom).

**No looking in between.** The rule is applied once, after all runs. More runs are not added because the result is close.

## The rule

Adam may become the default, and the bots may move, when all of these hold. The numbers are a proposal; the owner can change them until the [commit](#the-order-of-the-runs) that fixes them.

| Rule | Number | Why this number |
|---|---|---|
| Success | the lower bound of the difference is above -10 points; 97.5% at the first attempt, [more at each later one](#after-a-failure) | "about as good" |
| No weak kind | in no kind of task is Adam more than 30 points behind | a mean can hide a kind of work that does not go. With 8 runs an Adam that is truly as good passes this more than 99 times in 100 |
| Cost ratio over all tasks | at most 1.10 | "about the same", not ruled by a few dear tasks |
| Cost for each task done | at most 1.15 | what is really paid. It varies more, so it gets more room |
| Time | the middle of the tasks' time ratios is at most 1.5 | nobody waits at a bot's elbow, but twice as slow would be noticed |
| Stability | every [stability test](failure.md#what-has-to-pass) passes | a lost piece of work is worse than a slow one |

**If the cost ratios lie far apart.** The two cost rules hold when the pilot shows a spread of 0.3 or less. Above 0.3 one other rule stands in their place: cost for each task done at most 1.10. The spread is the standard deviation over the practice tasks of the logarithm of the cost ratio, after the part that comes from chance between runs is taken off. The reason: with a spread of 0.4 the two rules would let an Adam that costs 1.2 times as much pass 25 times in 100, and the other one 16.

How often success, kinds and cost together are passed at the first attempt, by the [simulation](evidence/brain-methods.md#how-often-the-rule-for-moving-gives-the-right-answer):

| Adam in truth | Passes |
|---|---|
| as good, for the same money | 96% |
| 3 points worse | 74% |
| 5 points worse | 45% |
| 10 points worse | 2.5% |
| as good, 1.1 times the cost | 62% |
| as good, 1.2 times the cost | 2% |
| 60 points worse in one kind of five tasks | 2% |

The result is published here with the tables, the versions and the task list, whether it passes or not. A new model or, after a pass, a new major change of the brain needs a new comparison.

### After a failure

- The brain is mended on the practice tasks. **The same commit of Adam is never compared again**: only a new one is, and with a new main run of both agents.
- **Each attempt has half the chance of a wrong pass that the one before had**: 2.5%, 1.25%, 0.625% and so on. So the chance that an Adam 10 points worse ever passes stays at about 5% or less, however many attempts there are, since 2.5 + 1.25 + 0.625 + ... comes to 5. With 5% at the first attempt the sum would be 10%. That is why the first bound is 97.5% and not 95%.

| Attempt | Lower bound | As good, for the same money: passes | 10 points worse: passes |
|---|---|---|---|
| 1 | 97.5% | 96% | 2.5% |
| 2 | 98.75% | 94% | 1.2% |
| 3 | 99.375% | 90% | 0.7% |
| 4 | 99.6875% | 86% | 0.3% |

- The count goes on until a comparison is passed. A new model, a new version of Claude Code or changed tasks do not set it back.
- The pilot is done again before each attempt, since the brain is another one, and so the cost rule may be the other one. The limits stay.
- After a second failure, a third of the scored tasks, drawn by lot, is replaced by new ones before the third attempt, and so before every second one after that, so that nothing is fitted to them. The new ones go through stage 3.
- The halving bounds the success rule only. The cost rules have no such bound: an Adam at 1.2 times the cost has its 2% at each attempt.

## Moving the bots

- **New bots.** Once the rule is passed, garam makes new cluster bots with Adam as their engine, from the release that [order](order.md#what-v010-builds) names. A new bot that needs a screen, a browser or an approval gets a present engine until Adam has these.
- **Taking the default back.** New bots get Claude Code again, by one setting, when two bots on Adam had to go back within 14 days, when a [stability test](failure.md#what-has-to-pass) fails on the build that garam pins, or when a fault that lost work or did it twice is not mended within 7 days. Bots that work well on Adam stay. The default returns when the cause is mended and the stability tests pass.
- **Present bots** move after that. One bot first: the one of [step 3](order.md#the-steps). Then three, then groups of at most a quarter of what is left. Each group works for 7 days before the next one starts.
- A bot moves by one setting in garam and goes back by the same one. What it has in work is finished where it was started.
- A bot that needs a screen, a browser or an approval does not move in v0.1.0.
- A moved bot goes back, and the next group waits, when one of these holds:
  - a piece of work is lost or done twice;
  - a person has to restart it;
  - over the 7 days, more than 1.25 times as much of its work is sent back to it as in the 4 weeks before, and at least three pieces more;
  - its cost for each finished piece of work, by the same price table, is above 1.25 times that of the 4 weeks before.
- For a new bot, which has no 4 weeks before, only the first two apply.
- 1.25 and not 1.10, because a bot's daily work varies more than fixed tasks do.
- The old way stays while any bot is on a present engine, those that need a screen too, and for 14 days after the last one has moved. Then it is deleted, with the [way a cluster swaps a model's key in](boxes.md#the-key-of-a-model-api).
- A comparison after that gives Claude Code its key at the door of the comparison's own place, by the [route for an engine inside](computers.md#two-kinds-of-computer), and needs nothing of the cluster's old way.

## Rationale

- [ADR 0017](adr/0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md): a comparison before the move, and why stability blocks and speed does not.
- Claude Code is the measure because the bots run on it now.
- Public results of other people were rejected as a basis: they measure another place, version and limit, and the place alone can shift a score by [6 points](evidence/brain-methods.md#comparing-agents).
- Five runs for each task were rejected: with 8, an Adam that is as good passes more often, and one that is 10 points worse does not.
- Limits from a person's guess of the time were rejected: a person's time says little about an agent's. Limits from the pilot were rejected: its tasks are others.
- One cost rule, the sum of all costs over the right runs, was rejected as the only one: a few dear tasks and luck in the number of right runs decide it.
- One run for each task was rejected: it cannot tell a weak agent from bad luck.
- A model as judge was rejected: it adds its own errors, and these tasks have an end state that can be checked.
- Public tasks may be known to the model. Both agents use the same model, so neither gains.

## Open questions

- Whether Harbor runs a MICA computer as its environment and lets Adam work from outside: tried first in [step 4](order.md#the-steps). If not, a small runner of our own reads the same task folders.
- What the main run costs: the pilot and the runs of Claude Code alone.
- Whether `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` goes on with a killed `claude -p` run as its documentation says: tried with a fake model before the commit that fixes everything.
- Whether other providers' models are compared too: when a bot is to use one.
