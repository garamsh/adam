# Comparison

Governs how Adam is compared with Claude Code on the same work, when a cluster bot may move to Adam, and which engine new bots get.

This is the accepted design of Adam. [Order](order.md#the-steps) says when the comparison is run. The code that judges is built, in [`bench/judge/`](../../bench/judge/report.py). The tasks and the runner are not, and nothing has been run.

## Contents

- The question
- The tasks
- What counts as right
- What is measured
- The same conditions
- The order of the runs
- The rule
- What the smaller comparison gives up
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
- A person who knows the field needs from 5 minutes to 2 hours. Its time limit is fixed with it: 60 minutes, and 2 hours for long work.
- Languages: Go, Python, TypeScript, Rust and shell, none above a third.

Fifteen more tasks, at least one of each kind, are for practice. The brain's prompt and numbers are changed on those only. Nobody tunes on the scored ones.

## What counts as right

- **A program decides, from the end state.** The task's own tests run after the agent has stopped, in a fresh copy of its result. The agent never sees them.
- Some tasks ask for something that runs, such as a service, and a copy would not have it. Each such task is marked beforehand; its tests run in the same computer after the agent's own processes have ended, and its instruction says that the service has to go on after that.
- Right means all of: the new tests pass, the tests that passed before still pass, and no file that the task put out of bounds has changed.
- Every task is checked before use: its solution passes five times out of five, and doing nothing fails five times out of five.
- No model judges, and no person does. A person may read the runs to explain a result, but takes no task out, and what is read there is not used to change the brain.
- **A broken task is found by a program, by signs fixed beforehand.** When the rule is passed at a look, and before the pass is given, each task whose runs all ended alike is checked again: its solution five times if no run was right, doing nothing five times if every run was. A task with right and wrong runs has shown that its tests can pass and can fail. A task that no longer passes the check is broken for both agents. The rule has to be passed with the broken tasks and without them, and both results are published. With fewer than 40 tasks left the judge gives no verdict.
- Out of time, out of money, a crash or a hang of the agent is a failure of the agent.
- A failure of the place (the computer did not start, the model's API was down for all, the tests could not be run) is run again for both agents. The runner records its sign, and the judge knows the signs. If more than 5% of the runs that a [look](#the-order-of-the-runs) needs fail so, all of the main run is done again; the judge says so before it shows any success or cost, and the attempt counts as not made.

## What is measured

| Measure | How |
|---|---|
| Success rate | right runs / all runs, each task with the same weight |
| Cost ratio of a task | the mean cost of Adam's runs of the task / the mean cost of Claude Code's. Failed runs are in it, with all they spent; one stopped at a limit counts what it had spent by then |
| Cost ratio over all tasks | the geometric mean of the ratios, so that no dear task outweighs the others. A ratio below 0.25 counts as 0.25 and one above 4 as 4, so that one very cheap failure does not pull it down |
| Cost for each task done | the cost of all runs, failed ones too / the number of right runs |
| Time | from the instruction to the agent's last answer; for each task the middle value of its runs |
| To explain a difference | model calls, tokens of each sort, share read from the cache, summaries, retries, tool errors |

- **Cost comes from tokens and one price table**, OpenRouter's public one of the day, the same for both agents. It is worked out call by call, because a [long request costs more for each token](evidence/comparison-size.md#the-model-and-its-price). The tokens are the four sorts the API reports: input, written to the cache, read from it, and output. Every call counts, also a helper model's.
- **Both run with an API key, never with a subscription login.** Each agent has a key of its own, and the sum is checked against the provider's usage report. A gap above 2% is explained before the result counts.
- A failed run that gave up early is cheap, and would make an agent look cheap in the first two. Cost for each task done catches that, so there is a rule for both.
- A run that spent nothing for a fault of the agent counts as nothing. If all runs of an agent on a task did, the ratio of the task is taken as 1, and the failures stand.
- The cost Claude Code states itself is noted and not used: it is an [estimate](evidence/brain-methods.md#comparing-agents).

## The same conditions

- **Model:** Claude Haiku 5.5, the default of our bots, called through OpenRouter. The same exact model id, effort, largest answer and window. No other model as a fallback, no fast mode. OpenRouter may send a request to any of several providers, so [both agents are held to one](evidence/comparison-size.md#the-model-and-its-price), Anthropic, with no other to fall back on.
- **Claude Code** as a bot runs it: one exact version, in a clean home, its usual tools and prompt, without a person's settings, memory or plugins. Updates are off. It runs with `claude -p` in the mode `bypassPermissions`, as a user who is not root, so that it never waits for a yes. Adam has no approval by default, so neither is asked.
- **Adam:** one commit of this repository, with the LLM brain and the MICA connection.
- **Place:** a new MICA computer for each run, from the same image, with the same CPU, memory and disk. Memory has a guaranteed amount and a hard limit three times as high.
- **Where each runs:** Claude Code inside the computer, Adam's brain outside, as each will be used. The key is in no computer: the door puts Claude Code's in ([engines](plugins.md#engines-that-act-by-themselves)).
- **Network:** the same allowed hosts, which are package mirrors only. Web search and fetching are off for both.
- **Text:** the same instruction, word for word, and the same file of house rules.
- **Limits:** the same for both on each task: the time limit of the [task](#the-tasks), and ten times the middle cost of Claude Code's [pilot](#the-order-of-the-runs) runs.
- **Killing and starting again**, for the tasks of that kind: the agent's own processes get `SIGKILL` once, at the moment a mark appears that the task fixes, such as the first run of its test command. If the mark has not appeared at a third of the time limit, they get it then. Commands the agent had started are left alone. After 10 s the agent is started again, with no new instruction: Claude Code with `--resume`, the id of its session and `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, Adam by starting its body.
- **Order:** the two agents run a task as a pair, one right after the other or together, on the same machine, in random order. At most four runs at once on a machine. More machines of the same kind may share the work. There is no least number of days: a slow or bad hour of the model's API meets both runs of a pair alike.

## The order of the runs

Four stages:

1. **The commit that fixes everything**: the 60 tasks and the practice tasks, the numbers of the rule and the code that judges. Before it, the code is tried with a fake model only. The owner can change the numbers until this commit and not after it.
2. **Pilot, on the practice tasks only**: 15 tasks, one run for each agent, 30 runs. The first eight tasks are each of another kind. **It may spend 2 US dollars in all and stops there**; one run may spend 0.20. It shows that the place, the limits and the counting of tokens work, and what a run costs. From it come the cost limit of a run and the expected bill: the mean cost of a run, times about 500 runs if Adam is as good and times 960 at most. If it stops before Claude Code has run eight tasks, the owner decides whether a dearer pilot is made.
3. The owner sets the budget, from stage 2.
4. **Main run**, in up to four blocks. In each block both agents run every task twice, 240 runs. After each block the judge is asked, and only its verdict decides whether the next one begins.

| Look | Runs of each task by each agent | Runs so far | Adam fails early when |
|---|---|---|---|
| 1 | 2 | 240 | its success is estimated more than 10 points behind, or its cost is above 1.10 times by more than 2 standard errors |
| 2 | 4 | 480 | its success is less than 0.7 standard errors above -10 points, or its cost is above 1.10 times by more than 1.6 |
| 3 | 6 | 720 | the same with 1.4 and 1.3 |
| 4 | 8 | 960 | it does not pass |

The judge reads [one line for each run](../../bench/judge/records.py) and gives one of four verdicts:

| Verdict | When |
|---|---|
| pass | [every part of the rule](#the-rule) holds at this look |
| fail | an early stop of the table above, the last look without a pass, or a failed stability test |
| continue | neither; or runs of this block, or checks of tasks, are still to do, which it lists |
| rerun | the place failed too often; or, at the first look only, Claude Code did fewer than half or more than nine tenths of its runs right. Then the tasks are too hard or too easy to tell two agents apart, and new ones need a new commit |

- **With continue and rerun the judge shows no numbers**, so nobody can act on a half-way result.
- **More runs than the blocks are never added** because the result is close, and a block that has begun is finished. Runs made after the look that decided do not count.
- If the code or a task turns out to be wrong during stage 2, it is mended by a new commit that says why, and stage 2 is done again. After the first run of stage 4 nothing is changed.
- If the budget ends while the verdict is continue, Adam has not passed. The next block may be run later if more money is given, because the looks and their bounds stay the same.

**Chance.** Runs of one task are alike, so the task is the unit: for each task the difference of the two success rates, then the mean of these, with a one-sided lower bound from the spread between tasks (t with one degree of freedom less than there are tasks: 59 for all 60, fewer without the broken ones).

**Looking four times is paid for.** Each look gives chance one more turn, so each has a stricter bound than a single look would: 99.1% and not 97.5%. With them an Adam 10 points worse passes 2.3% of first attempts, and 2.5% [if nobody obeyed the early stops](evidence/comparison-size.md#the-chosen-design), which can only make a pass rarer.

## The rule

Adam may become the default, and the bots may move, when all of these hold. The numbers are a proposal; the owner can change them until the [commit](#the-order-of-the-runs) that fixes them.

| Rule | Number | Why this number |
|---|---|---|
| Success | the lower bound of the difference is above -10 points; 99.1% at each look of the first attempt, [more at each later one](#after-a-failure) | "about as good" |
| No weak kind | in no kind of task is Adam more than 30 points behind | a mean can hide a kind of work that does not go. It is judged on few runs at the first look, so there it can also hold back a good Adam, which then goes on to the next block |
| Cost ratio over all tasks | at most 1.10 | "about the same", not ruled by a few dear tasks |
| Bound of the cost ratio | the upper bound of the ratio over all tasks is below 1.20; 99.7% at each look | with few runs a dear Adam can look cheap by luck. This bound pays for that and for looking four times |
| Cost for each task done | at most 1.10 | what is really paid |
| Time | the middle of the tasks' time ratios is at most 1.5 | nobody waits at a bot's elbow, but twice as slow would be noticed |
| Stability | every [stability test](failure.md#what-has-to-pass) passes | a lost piece of work is worse than a slow one. They need no run of the comparison, so they pass before its first one |

A pass needs every part at the same look. Early stops look at success and cost only; a weak kind or a slow Adam goes on, and fails at the last look. The cost rules hold always, whatever the pilot shows.

How often all of it is passed at the first attempt, and after how many of the 960 runs it is decided, by the [simulation](evidence/comparison-size.md#the-chosen-design), which uses the code that judges:

| Adam in truth | Passes | Main runs on average |
|---|---|---|
| as good, for the same money | 91% | 497 |
| 3 points worse | 62% | 624 |
| 5 points worse | 35% | 633 |
| 10 points worse | 2.3% | 434 |
| as good, 1.1 times the cost | 47% | 748 |
| as good, 1.2 times the cost | 1.5% | 592 |
| 60 points worse in one kind of five tasks | 2.3% | 726 |

The result is published here with the tables, the versions, the look that decided and the task list, whether it passes or not. A new model or, after a pass, a new major change of the brain needs a new comparison.

### After a failure

- The brain is mended on the practice tasks. **The same commit of Adam is never compared again**: only a new one is, and with a new main run of both agents.
- **Each attempt has half the chance of a wrong pass at each look that the one before had**: 0.9%, 0.45%, 0.225% and so on, and the same for the bound of the cost. So the chance that an Adam 10 points worse ever passes stays at about 5%, however many attempts there are: the first four add up to 4.5, and all to about 4.8.

| Attempt | Lower bound at each look | As good, for the same money: passes | 10 points worse: passes |
|---|---|---|---|
| 1 | 99.1% | 91% | 2.3% |
| 2 | 99.55% | 88% | 1.2% |
| 3 | 99.775% | 84% | 0.6% |
| 4 | 99.8875% | 77% | 0.3% |

- The count goes on until a comparison is passed. A new model, a new version of Claude Code or changed tasks do not set it back.
- The pilot is done again before each attempt, to see that the new commit runs. The cost limit stays that of the first pilot.
- After a second failure, a third of the scored tasks, drawn by lot, is replaced by new ones before the third attempt, and so before every second one after that, so that nothing is fitted to them. The new ones are checked before use like the first.
- The bound of the cost is halved too, so an Adam at 1.2 times the cost passes less often at each attempt. That holds only while the cost ratios of the tasks lie close together: if they lie far apart, it has 7.1% at the first attempt and still 1.5% at the fourth.

## What the smaller comparison gives up

The design before this one always made 960 runs in one go, after 120 of Claude Code alone. [Both were simulated](evidence/comparison-size.md#the-designs-side-by-side) under the same assumptions. What is lost:

- **A good Adam fails a little more often**: one that is as good passes 91% and not 93%, one 5 points worse 35% and not 41%. If the agents differ much from task to task, it is 76% and not 80%.
- **At worst it is as long**: a close result takes all 960 runs.
- **The numbers of an early pass are rough, and look a little too good**: one stops early when chance was kind. The verdict is sound; the published difference is not to be quoted as Adam's true one, and the text of the result says so.
- **A weak kind is seen less clearly.** An early pass rests on 10 runs of each agent in a kind of five tasks, and not on 40.
- **Limits no longer fit each task.** They came from two runs of Claude Code on that task. Now one wide limit holds for all, so a run that goes round in circles costs more before it ends.
- **Tasks that Claude Code never does, or always, stay in.** They tell the agents apart little. Only a set that is too easy or too hard as a whole is refused, at the first look.
- **A task that broke in the middle of the main run can be missed**, if it had been done right before. The old way checked all 60 again.
- **One day may decide.** A day on which the model answers unusually is met by both agents alike, but the result then speaks for that day.

## Moving the bots

- **New bots.** Once the rule is passed, garam makes new cluster bots with Adam as their engine, from the release that [order](order.md#what-v010-builds) names. A new bot that needs a screen, a browser or an approval gets a present engine until Adam has these.
- **Taking the default back.** New bots get Claude Code again, by one setting, when two bots on Adam had to go back within 14 days, when a [stability test](failure.md#what-has-to-pass) fails on the build that garam pins, or **at once when it is confirmed that work was lost or done twice**. Bots that work well on Adam stay. The default returns when a build with the fault mended has passed the stability tests.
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
- One look after 960 runs was rejected: most comparisons are clear long before. A single look after 240 or 480 runs was rejected too: an Adam that is as good would fail too often.
- 120 tasks with half as many runs of each were rejected for now: they gain most when the agents differ much from task to task, which is not known, and 60 more tasks would have to be made. The first main run shows the spread.
- At least three days for the main run were rejected: the two runs of a pair share their hour, so its luck falls out of the difference.
- Runs of Claude Code alone before the main run were rejected: 120 runs that are not in the result. Its runs in the first block show whether the tasks are too easy or too hard.
- Limits from a person's guess of the time were rejected: a person's time says little about an agent's. The cost limit does come from the pilot, whose tasks are others; that is why it is ten times the middle and not three.
- One cost rule alone was rejected. The sum of all costs over the right runs can hide, behind a few dear tasks, that most tasks cost more; the ratio over all tasks can be made to look good by cheap failures.
- Choosing the cost rule by what the pilot shows was rejected: a pilot can be run again until it shows what one wants.
- One run for each task was rejected: it cannot tell a weak agent from bad luck.
- A model as judge was rejected: it adds its own errors, and these tasks have an end state that can be checked.
- Public tasks may be known to the model. Both agents use the same model, so neither gains.

## Open questions

- Whether Harbor runs a MICA computer as its environment and lets Adam work from outside: tried first in [step 4](order.md#the-steps). If not, a small runner of our own reads the same task folders.
- What the main run costs: the pilot.
- How far the agents lie apart from task to task, which the simulation guesses: the first main run. The rule is not changed by it within that comparison.
- Whether Claude Code can be held to one provider at OpenRouter without a setting of the whole account: tried before the commit that fixes everything.
- Whether `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` goes on with a killed `claude -p` run as its documentation says: tried with a fake model before the commit that fixes everything.
- Whether other providers' models are compared too: when a bot is to use one.
