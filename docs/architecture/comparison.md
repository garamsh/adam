# Comparison

Governs how Adam is compared with Claude Code on the same work, when a cluster bot may move to Adam, and which engine new bots get.

This is the accepted design of Adam. [Order](order.md#the-steps) says when the comparison is run. The code that judges, in [`bench/judge/`](../../bench/judge/report.py), the tasks and the runner, in [`bench/runner/`](../../bench/runner/__main__.py), are built. The [pilot](#the-order-of-the-runs) has been run; no scored run has. The main run is put off until the owner sets its budget, and v0.1.0 does not wait for it ([ADR 0024](adr/0024-the-comparison-and-the-move-of-the-bots-are-no-part-of-v0-1-0.md)).

## Contents

- The question
- The tasks
- What counts as right
- What is measured
- The same conditions
- What a container does not show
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
- **A broken task is found by a program, by signs fixed beforehand.** When the rule is passed at a look, and before the pass is given, each task whose runs all ended alike is checked again: its solution five times if no run was right, doing nothing five times if every run was. A task with right and wrong runs has shown that its tests can pass and can fail. A task that no longer passes the check is broken for both agents. The rule has to be passed with the broken tasks and without them, and both results are published. With fewer than 40 sound tasks left it is no pass. The program that checks writes its result through the judge, not a person.
- Out of time, out of money, a crash or a hang of the agent is a failure of the agent.
- **Errors of a model call are of two sorts.** Of the provider's side: 401, 402, 403, 404, 408, 429, any 5xx, no answer and a broken-off answer. Of the agent: a refusal that says the request is wrong, such as 400, 413 for one too large or 422, any other 4xx, and a request the runner's gate refuses.
- **The last error after the last answer decides** whose a run's end is, also for a run that was never answered. If it is of the provider's side, a run that the model never answered is a failure of the place, and so is one that had answers and whose work is not right; a run that met its cost limit is counted as that. If it is the agent's, the run is the agent's: a wrong answer, a crash or a limit, and it is not run again.
- **The model is asked before the first run**, by one very small request through the gate, with the model, provider and effort of the runs and a tool. Without an answer no run begins, and what the provider said is shown. Its cost is counted with the runs'. No run begins either once two runs in a row were never answered, whoever the errors were of, and what was said of the last is shown. The pilot's summary says how many runs were never answered.
- A failure of the place (the computer did not start, the model did not answer as above, the budget of all runs cut the run, the tests could not be run) is run again for both agents. That is the main comparison; the pilot, which is not scored, runs again only the agent whose run failed so. The runner records its sign, and the judge knows the signs. If more than 5% of the runs that a [look](#the-order-of-the-runs) needs fail so, all of the main run is done again; the judge says so before it shows any success or cost, and the attempt counts as not made.

## What is measured

| Measure | How |
|---|---|
| Success rate | right runs / all runs, each task with the same weight |
| Cost ratio of a task | the mean cost of Adam's runs of the task / the mean cost of Claude Code's. Failed runs are in it, with all they spent; one stopped at a limit counts what it had spent by then |
| Cost ratio over all tasks | the geometric mean of the ratios, so that no dear task outweighs the others. A ratio below 0.25 counts as 0.25 and one above 4 as 4, so that one very cheap failure does not pull it down |
| Cost for each task done | the cost of all runs, failed ones too / the number of right runs |
| Time, for reference only | from the instruction to the agent's last answer; for each task the middle value of its runs. Reported for each agent, the middle of the tasks, and as the middle of the tasks' ratios |
| To explain a difference | model calls, tokens of each sort, share read from the cache, summaries, retries, tool errors |

- **No rule reads the time**, since the runs are timed on a PC that does other work too. A run stopped at its time limit is still a failure.
- **Cost comes from tokens and one price table**, OpenRouter's public one of the day, the same for both agents. It is worked out call by call, because a [long request costs more for each token](evidence/comparison-size.md#the-model-and-its-price). The tokens are the sorts the API reports: input, written to the cache, read from it, and output. Writing for an hour costs more than writing for five minutes, so both agents write for five minutes only. Every call counts, also a helper model's.
- **Both run with an API key, never with a subscription login.** Each agent has a key of its own, and the sum is checked against the provider's usage report. A gap above 2% is explained before the result counts.
- A failed run that gave up early is cheap, and would make an agent look cheap in the first two. Cost for each task done catches that, so there is a rule for both.
- **A cost of nothing is believed only from a run that never reached the model.** Each record states how many calls the model's API answered, and the judge refuses a record in which one of the two is zero and the other is not. A run that is right, or that met its cost limit, cannot have made no call.
- A run that spent nothing for a fault of the agent counts as nothing. If all runs of an agent on a task did, the ratio of the task is taken as 1, and the failures stand.
- The cost Claude Code states itself is noted and not used: it is an [estimate](evidence/brain-methods.md#comparing-agents).

## The same conditions

- **Model:** Claude Haiku 5.5, called through OpenRouter. The same exact model id with its date, medium effort, answers of at most 32,000 tokens and a window of 200,000. No other model as a fallback, no fast mode, and every model setting of Claude Code, its helpers' too, names the same one.
- **Provider:** OpenRouter may send a request to any of several providers, so every request of both agents carries the same limit: `google-vertex` only, with no other to fall back on. The runner's gate puts it on each request, over whatever the agent asked. It is this one because the account allows only this provider. OpenRouter [guarantees Claude Code only with Anthropic](evidence/comparison-size.md#the-model-and-its-price) as the provider, so a result of this comparison holds for Claude Code outside that guarantee, and it is published with this said.
- **Claude Code** as a bot runs it: one exact version, in a clean home, its usual tools and prompt, without a person's settings, memory or plugins. Updates are off. It runs with `claude -p` in the mode `bypassPermissions`, as a user who is not root, so that it never waits for a yes. Adam has no approval by default, so neither is asked.
- **Adam:** one commit of this repository, with the LLM brain and the MICA connection. Its run is over at once when its body is [idle](core.md#open-actions-after-a-loss) or its brain is stuck. When the brain waits for an input and an action is still open, as a command that it left running, the run goes on until no action is open or the brain has waited 10 minutes without a break, whichever comes first, and always within the task's time limit; after an outcome that wakes the brain, the 10 minutes begin anew at its next wait. A run of Adam so waits for what it left open, as [`claude -p` waits for a background command](evidence/brain-methods.md) and then takes one more turn. A run that is over in such a wait is timed to the start of that wait, and one that meets the task's time limit in it has not run out of time, since the brain had finished. The record of a run of Adam says in `explain` how many actions were open at its end, so that a run that was ended with one open can be told apart.
- **Place:** a new container for each run, on one PC, from the image of the task, the same for both. Both have the task's CPU and memory as a hard limit, no guaranteed amount of memory and no limit on the disk, and the same network. [What a container does not show](#what-a-container-does-not-show) is published with the result.
- **Where each runs:** Claude Code inside the container, Adam's body outside it, as each will be used. Adam's MICA connection reaches the container through a door that the runner serves on the PC: it does the calls of MICA's node API with `docker exec`, as the user that Claude Code runs as, and no container gets the Docker socket. Neither agent and no container of a task holds the model's key: the runner's gate, the only way to the model, adds it. No container of the comparison has a folder or a file of the PC mounted into it, has privileges or has the Docker socket. The gate's code is in an image, the key goes to the gate over its input and stays in its memory, and the runner writes the most a call can cost to the ledger on the PC's disk before the gate sends the call, so that a gate or a runner that dies forgets no money.
- **Network:** none but the way to the model, for both agents, with web search and fetching off: what a task depends on is in its image, only a task whose work includes getting packages says in its task file that the package mirror is on, from which the version that holds the answer cannot be got, and a task that retraces a public project's fix or feature never has the mirror.
- **Text:** the same instruction, word for word, and the same file of house rules.
- **Limits:** the same for both on each task. Time: that of the [task](#the-tasks). Cost: ten times the middle cost of Claude Code's [pilot](#the-order-of-the-runs) runs, and 2 US dollars for long work, whose requests grow past the size at which [each token costs five times as much](evidence/comparison-size.md#what-a-run-of-long-work-may-cost).
- **The limit of a run is held by what it has spent:** once the settled cost of its calls has reached the limit, the gate refuses its next one. The call that reaches it is answered and counted whole, so a run of either agent can end a little over its limit: by its last call, or by the calls it had on the way at once. A call on its way does not count against the limit of its run. A call that may have been billed and did not come back whole counts at the most it could have cost. So does one never settled, as when the runner dies, in the run's record and in the budget; such a run is not gone on with.
- **The budget of all runs is held by the most a call can cost:** 2 US dollars for the pilot, the owner's sum for the main run. A call is sent only if what is settled, what is reserved for calls on their way and its own most are within the budget, so it is never passed. A run that the budget cut is not at its cost limit: unless its work is right, it is a failure of the place. The pilot's budget is one over every folder it is run in, while a run's cost and its limit count the calls of its own folder alone, so that a pilot begun again does not put the earlier one's money on its runs. The ledger keeps of each call when it was made, its tokens, how long it took and how it ended, and no text of it.
- **Killing and starting again**, for the tasks of that kind: the agent's own processes get `SIGKILL` once, 2 s after a mark appears that the task fixes, such as the first run of its test command. An agent writes its session down a moment after it acts, and a kill inside that moment tests nothing: Claude Code, killed within 0.05 s of its command's start, had no conversation to go on with. An agent that ends within the 2 s is not killed. If the mark has not appeared at a third of the time limit, they get it then. Commands the agent had started are left alone. After 10 s the agent is started again, with no new instruction: Claude Code with `--resume`, the id of its session and `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, Adam by starting its body.
- **Order:** the two agents run a task as a pair, one right after the other or together, on the same machine, in random order. The pairs of a block come in random order too, but in the first block every pair of long work comes after all the others, so that the [check before long work](#the-check-before-long-work) can stop before it. At most four runs at once on a machine. More machines of the same kind may share the work.
- **Blocks begin at different times of the day:** each at least 6 hours after the one before began, and its clock time at least 3 hours from that of every earlier one. A block of 240 runs takes about 10 hours, so four of them begin at 0, 10, 20 and 6 o'clock and nobody waits. With more machines a block is shorter, and the wait is then the price for not measuring one hour only. There is no least number of days.

## What a container does not show

The comparison measures Adam's brain, core and MICA connection, not a MICA computer:

- **The kernel is the PC's**, shared by every run and by the PC's other work, and no virtual machine stands around a run.
- **Memory is not MICA's.** A MICA computer has a guaranteed amount and a hard limit three times as high; here the task's memory is the hard limit and nothing is guaranteed.
- **The disk has no limit**, so no run fills it.
- **Adam's body is outside the task's limits.** Claude Code's processes share the task's CPU and memory with the commands they start; Adam's body uses the PC's, and only the commands it runs are under the limits.
- **The door is not MICA's node.** Its limits, delays and faults, a computer that sleeps, moves or is lost, and its network rules are not met. The [suites](computers.md#the-mica-connection) and the stability tests cover the connection.
- **Time is that of a shared PC.** What else runs on it can slow a run.

## The order of the runs

Four stages:

1. **The commit that fixes everything**: the 60 tasks and the practice tasks, the numbers of the rule and the code that judges. Before it, the code is tried with a fake model only. The owner can change the numbers until this commit and not after it.
2. **Pilot, on the practice tasks only**: 15 tasks, one run for each agent, 30 runs. The first eight tasks are each of another kind. **It may spend 2 US dollars in all and stops there**; one run may spend 0.20, and one of long work 0.50. It shows that the place, the limits and the counting of tokens work, and what a run costs. From it come the cost limit of a run and the expected bill: the mean cost of a run, times about 520 runs if Adam is as good and times 960 at most. Runs that were cut off would have cost more, so the expected bill names their number and is then too low. If the pilot stops before Claude Code has run eight tasks, the owner decides whether a dearer pilot is made.
3. The owner sets the budget, from stage 2.
4. **Main run**, in up to four blocks. It begins with a command of the judge, which writes down the commit of Adam, the version of Claude Code and the exact model. In each block both agents run every task twice, 240 runs. After each block the judge is asked, and only its verdict decides whether the next one begins; in the first block it is asked [before the long work](#the-check-before-long-work) too.

| Look | Runs of each task by each agent | Runs so far | Adam fails early when |
|---|---|---|---|
| 1 | 2 | 240 | its success is estimated more than 10 points behind, or its cost is above 1.10 times by more than 2 standard errors |
| 2 | 4 | 480 | its success is less than 0.7 standard errors above -10 points, or its cost is above 1.10 times by more than 1.6 |
| 3 | 6 | 720 | the same with 1.4 and 1.3 |
| 4 | 8 | 960 | it does not pass |

### The check before long work

This section covers the one look inside a block. It is made in the first block, when every run of the 55 tasks that are not long work is done, and no run of long work has begun.

- **It says fail or continue, and nothing else**: no pass, no numbers and no rerun of the tasks. A fail is a failed [attempt](#what-counts-as-an-attempt), and no long work is run.
- **Adam fails** when, over those 55 tasks, its success is estimated more than 10 points behind, or its cost is above 1.10 times by more than 1.0 standard errors. These are the measures of the early stops in the table above, on fewer tasks.
- **Where Claude Code did fewer than half or more than nine tenths of these runs right**, it says continue, and the first look says what to do.
- **What it costs and what it saves**, by the [simulation](evidence/comparison-size.md#the-check-before-long-work): a good Adam passes its first attempt in 89.1% and not 89.5%. It stops 46% of the Adams 10 points worse and 59% of those at 1.2 times the cost, and none of them passes more often with it. Where it stops, the 20 runs of long work of the first block are not made, at up to 2 US dollars each.
- **It was added after the pilot, and because of what the pilot showed**: Adam's one run of long work cost about 80 times its mean run of other work, so long work is most of the money. Adam, the tasks and the limits are as they were in the pilot, so the pilot is not done again.

The most it can take, if every run went to its limits, with L for the cost limit of a run that is not long work:

| | Runs | Expected time | Longest time | Highest cost | With L = 0.20 US dollars |
|---|---|---|---|---|---|
| One block | 240 | 10 h | 65 h | 220 L + 40 | 84 |
| All four | 960 | 40 h | 260 h | 880 L + 160 | 336 |

Expected time is at 10 minutes for a run, longest at 60 and 120 minutes, both with four runs at once. The owner's budget stops the runs before the highest cost.

**Three files.** The judge reads the plan, [`bench/plan.json`](../../bench/plan.json), in the form [that it sets](../../bench/judge/plan.py): the 60 tasks, fixed by the first commit; [the records](../../bench/judge/records.py), one line for each run, written by the runner; and [the state](../../bench/judge/state.py), which only the judge's own commands write. The state holds every comparison begun, its versions, the checks of its tasks and its end.

The judge gives one of five verdicts:

| Verdict | When |
|---|---|
| pass | [every part of the rule](#the-rule) holds at this look |
| fail | the check before long work, an early stop of the table above, or the last look without a pass |
| continue | neither; or runs of this block, or checks of tasks, are still to do, which it lists |
| rerun-place | the place failed too often: all runs are done again |
| rerun-tasks | at the first look only: Claude Code did fewer than half or more than nine tenths of its runs right. The tasks are too hard or too easy to tell two agents apart, and new ones need a new commit |

- **With continue, the two reruns and a fail of the check before long work the judge shows no numbers.** A list of tasks to check does tell that the comparison is about to be passed. It changes nothing: a program makes the checks, and they can only take a pass away.
- **More runs than the blocks are never added** because the result is close, and a block that has begun is finished, except that the [check before long work](#the-check-before-long-work) can end the first. Runs made after the look that decided do not count, and the judge says how many there were.
- If the code or a task turns out to be wrong during stage 2, it is mended by a new commit that says why, and stage 2 is done again. The cost limit comes from the last pilot before the first main run, and stays for the second attempt. After the first run of stage 4 nothing is changed.
- If the budget ends while the verdict is continue, Adam has not passed. The next block may be run later, because the looks and their bounds stay the same, but only with the same commit of Adam, the same version of Claude Code and the same dated model. The judge refuses records of any other. [What it counts as](#what-counts-as-an-attempt) is fixed too.

**Chance.** Runs of one task are alike, so the task is the unit: for each task the difference of the two success rates, then the mean of these. The mean has to lie above -10 points by enough standard errors, taken from the spread between tasks (Student's t with one degree of freedom less than there are tasks: 59 for all 60, fewer without the broken ones).

**Tasks that are lost whole.** An Adam that lacks one ability fails a few tasks always and does the rest as well as Claude Code. The differences then lean to one side, and t lets it pass too often. So t is corrected for that lean, by [Hall's formula](evidence/comparison-size.md#the-correction-for-skew), when it goes against Adam.

**Looking four times is paid for.** Each look gives chance one more turn, so each has a stricter bound than a single look would: 99.25% and not 97.5%. With them an Adam 10 points worse passes 1.9% of first attempts, and 2.7% in the worst shape of that gap [that was tried](evidence/comparison-size.md#ten-points-worse-in-other-shapes), a little above the 2.5% aimed at. [Luck that meets one agent only](#what-the-smaller-comparison-gives-up) is not in these numbers. The early stops can only make a pass rarer.

## The rule

Adam may become the default, and the bots may move, when all of these hold. The numbers are a proposal; the owner can change them until the [commit](#the-order-of-the-runs) that fixes them.

| Rule | Number | Why this number |
|---|---|---|
| Success | the lower bound of the difference, corrected for a lean, is above -10 points; 99.25% at each look of the first attempt, [99.625% at the second](#after-a-failure) | "about as good" |
| No weak kind | in no kind of task is Adam more than 30 points behind | a mean can hide a kind of work that does not go. It is judged on few runs at the first look, so there it can also hold back a good Adam, which then goes on to the next block |
| Limits | in no kind of task did half or more of the runs, of both agents together, meet a time or cost limit | when both are cut off, both fail and look alike, and nothing was measured |
| Cost ratio over all tasks | at most 1.10 | "about the same", not ruled by a few dear tasks |
| Bound of the cost ratio | the upper bound of the ratio over all tasks is below 1.20; 99.7% at each look | with few runs a dear Adam can look cheap by luck. This bound pays for that and for looking four times |
| Cost for each task done | at most 1.10 | what is really paid |
| Stability | every [stability test](failure.md#what-has-to-pass) passes | a lost piece of work is worse than a slow one. They need no run of the comparison, so the judge begins none without them |

A pass needs every part at the same look. Early stops, the check before long work among them, look at success and cost only; a weak kind or a kind cut off by the limits goes on, and fails at the last look. The cost rules hold always, whatever the pilot shows.

How often all of it is passed at the first attempt, and after how many of the 960 runs it is decided, by the [simulation](evidence/comparison-size.md#the-check-before-long-work), which uses the code that judges, the check before long work included:

| Adam in truth | Passes | Main runs on average |
|---|---|---|
| as good, same cost | 89% | 520 |
| 3 points worse | 58% | 638 |
| 5 points worse | 31% | 636 |
| 10 points worse | 1.9% | 414 |
| 10 points worse, half of it tasks lost whole | 2.1% | 418 |
| the same, and Claude Code does a task nearly always or nearly never | 2.7% | 431 |
| 10 points worse, all of it tasks lost whole | 1.8% | 420 |
| 1.1 times the cost | 45% | 704 |
| 1.2 times the cost | 1.4% | 449 |
| 40 points worse in one kind of five tasks | 22% | 753 |
| 60 points worse in one kind of five tasks | 2.0% | 723 |

The result is published here with the tables, the versions, the look that decided, how often the tasks were changed or the place failed, and the task list, whether it passes or not. A new model or, after a pass, a new major change of the brain needs a new comparison.

### What counts as an attempt

- **A comparison is an attempt from the first run of the main run on.** The judge counts them in the state.
- Two ends are no attempt: the place failed too often, as often as it happens, and the tasks were too easy or too hard, **once**. A second change of the tasks counts, since each change throws away a block in which Claude Code had luck. How much that helps a worse Adam is [in the simulation](evidence/comparison-size.md#ten-points-worse-in-other-shapes).
- A comparison that stopped is either gone on with, as it was, or given up. Given up, it is a failed attempt, also when the reason was money or a model that is no longer offered.
- No new comparison begins while one is open.

### After a failure

- The brain is mended on the practice tasks. **The same commit of Adam is never compared again**, and the judge refuses it: only a new one is, and with a new main run of both agents.
- **The version of Adam that is current when the comparison begins has two attempts, its later builds included.** If both fail, the comparison stops. Whether it goes on is then settled by a new design and a decision of the owner. The judge refuses to begin a third attempt.
- **The second attempt has a stricter bound**: at each look 0.375% is left to chance and not 0.75%, and for the bound of the cost 0.15% and not 0.3%. The chance that an Adam 10 points worse passes one of the two is about 2.9%, and 4.6% in the worst shape tried. An Adam that is as good fails both in about 2%.

| Attempt | Lower bound at each look | As good, for the same money: passes | 10 points worse: passes | The worst shape of it |
|---|---|---|---|---|
| 1 | 99.25% | 89% | 1.9% | 2.7% |
| 2 | 99.625% | 85% | 1.0% | 2.0% |
| one of the two | | 98% | 2.9% | 4.6% |

- The count ends with a pass. A new model, a new version of Claude Code or changed tasks do not set it back.
- The pilot is done again before the second attempt, to see that the new commit runs.
- An Adam at 1.2 times the cost passes in 1.4% and 1.0%. If the cost ratios of the tasks lie far apart, it is 6.9% and 4.3%.

## What the smaller comparison gives up

The design before this one always made 960 runs in one go, after 120 of Claude Code alone. [Both were simulated](evidence/comparison-size.md#the-designs-side-by-side) under the same assumptions. What is lost:

- **A good Adam fails a little more often**: one that is as good passes 89% and not 93%, one 5 points worse 31% and not 41%. If the agents differ much from task to task, it is 73% and not 80%. Part of this pays for an Adam that loses tasks whole, which the design before let pass too often.
- **At worst it is as long**: a close result takes all 960 runs. The limits are wider than before, so the longest time and the highest cost [are higher](#the-order-of-the-runs).
- **The numbers of an early pass are rough, and look a little too good**: one stops early when chance was kind. The verdict is sound; the published difference is not to be quoted as Adam's true one, and the text of the result says so.
- **A weak kind is seen less clearly.** An early pass rests on 10 runs of each agent in a kind of five tasks, and not on 40. An Adam 40 points worse in one such kind, more than the 30 allowed, passes in 22% and not 15%.
- **Limits no longer fit each task.** They came from two runs of Claude Code on that task. Now one wide limit holds for all, so a run that goes round in circles costs more before it ends. The limit for long work is an estimate made without a run.
- **Tasks that Claude Code never does, or always, stay in.** They tell the agents apart little. Only a set that is too easy or too hard as a whole is refused, at the first look.
- **A task that broke in the middle of the main run can be missed**, if it had been done right before. The old way checked all 60 again.
- **A bad hour can hurt one agent more.** If the model's API is slow or fails, both runs of a pair meet it, but the one that copes worse loses more, and the spread between tasks does not show that. If luck of 3 points met all of Adam's runs in a block, an Adam 10 points worse would pass in 3.6%, with 6 points in 9.3%. Three days did not guard against it either. Blocks at different times of the day make the same bad hour less likely to meet all of them.

## Moving the bots

- **New bots.** Once the rule is passed, garam makes new cluster bots with Adam as their engine, from the release that [order](order.md#what-v010-builds) names. A new bot that needs a screen, a browser or an approval gets a present engine until Adam has these.
- **Taking the default back.** New bots get Claude Code again, by one setting, when two bots on Adam had to go back within 14 days, when a [stability test](failure.md#what-has-to-pass) fails on the build that garam pins, or **at once when it is confirmed that work was lost or done twice**. Bots that work well on Adam stay. The default returns when a build with the fault mended has passed the stability tests.
- **Present bots** move after that. One bot first: the one of [step 3](order.md#the-steps). Then three, then groups of at most a quarter of what is left. Each group works for 7 days before the next one starts.
- A bot moves by one setting in garam and goes back by the same one. What it has in work is finished where it was started.
- A bot that needs a screen, a browser or an approval does not move until Adam has these.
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
- [ADR 0024](adr/0024-the-comparison-and-the-move-of-the-bots-are-no-part-of-v0-1-0.md): the comparison is no longer part of v0.1.0.
- Claude Code is the measure because the bots run on it now.
- A new MICA computer for each run was rejected: both agents work in the same kind of container on one PC, which needs no cluster, and [what that leaves out](#what-a-container-does-not-show) is the computer and not the agents.
- Public results of other people were rejected as a basis: they measure another place, version and limit, and the place alone can shift a score by [6 points](evidence/brain-methods.md#comparing-agents).
- One look after 960 runs was rejected: most comparisons are clear long before. A single look after 240 or 480 runs was rejected too: an Adam that is as good would fail too often.
- 120 tasks with half as many runs of each were rejected for now: they gain most when the agents differ much from task to task, which is not known, and 60 more tasks would have to be made. The first main run shows the spread.
- At least three days for the main run were rejected: the two runs of a pair share their hour, so what an hour does to both alike falls out of the difference. For what it does to one of them only, blocks begin at different times of the day.
- Student's t without a correction was rejected: an Adam that loses some tasks whole passed it too often. Johnson's formula was rejected for Hall's: it corrects as much, but with few lost tasks a better Adam can score lower by it.
- Runs of Claude Code alone before the main run were rejected: 120 runs that are not in the result. Its runs in the first block show whether the tasks are too easy or too hard.
- A rule that the middle of the tasks' time ratios is at most 1.5 was rejected: the runs are timed on a PC that does other work too, so the ratio says as much about that work as about the agents. It is reported for reference.
- Limits from a person's guess of the time were rejected: a person's time says little about an agent's. The cost limit does come from the pilot, whose tasks are others; that is why it is ten times the middle and not three.
- One cost limit for all tasks was rejected: long work would be cut off for both agents, and two agents that both fail look alike.
- One cost rule alone was rejected. The sum of all costs over the right runs can hide, behind a few dear tasks, that most tasks cost more; the ratio over all tasks can be made to look good by cheap failures.
- Choosing the cost rule by what the pilot shows was rejected: a pilot can be run again until it shows what one wants.
- One run for each task was rejected: it cannot tell a weak agent from bad luck.
- A model as judge was rejected: it adds its own errors, and these tasks have an end state that can be checked.
- Public tasks may be known to the model. Both agents use the same model, so neither gains.

## Open questions

- What the main run costs: the pilot.
- How far the agents lie apart from task to task, which the simulation guesses: the first main run. The rule is not changed by it within that comparison.
- What a run of long work costs: the pilot shows it up to 0.50 US dollars.
- Whether `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` goes on with a killed `claude -p` run as its documentation says: tried with a fake model before the commit that fixes everything.
- Whether other providers' models are compared too: when a bot is to use one.
