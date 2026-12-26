# Comparison

Governs how Adam is compared with Claude Code on the same work, and when a cluster bot may move to Adam.

This is the accepted design of Adam. [Order](order.md#the-steps) says when the comparison is run. Nothing described here is built or run.

## Contents

- The question
- The tasks
- What counts as right
- What is measured
- The same conditions
- How many runs
- The rule
- Moving the bots
- Rationale
- Open questions

## The question

Does Adam, with the same model, do the work of a command-line bot about as well as Claude Code, for about the same money? The rule and the tasks are fixed in this repository, by commit, before the first scored run.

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
| Broken off and resumed | 5 | the agent is killed once in the middle and started again |
| Tool server | 5 | read from and write to a fake server, among 200 tools |

How a task is chosen:

- It is like work the bots do. The shares above are a first guess. They are set by counting the kinds of the bots' last 200 finished pieces of work; only the counts are used, never the texts.
- It is public, with a licence that lets us use it. It holds no secret, no private code and no personal data, and nothing of our service.
- It has one clear end state that a program can check.
- A person who knows the field needs from 5 minutes to 2 hours. At most 10 of the 60 are solved every time or never by Claude Code in the pilot.
- Languages: Go, Python, TypeScript, Rust and shell, none above a third.

Fifteen more tasks of the same kinds are for practice. The brain's prompt and numbers are changed on those only. Nobody tunes on the scored ones.

## What counts as right

- **A program decides, from the end state.** The task's own tests run after the agent has stopped, in a fresh copy of its result. The agent never sees them.
- Right means all of: the new tests pass, the tests that passed before still pass, and no file that the task put out of bounds has changed.
- Every task is checked before use: its solution passes five times out of five, and doing nothing fails five times out of five.
- No model judges. A person reads all runs in which the two agents differ on a task by three or more of five, to find broken tasks, without being told which agent it was. A broken task is taken out for both, with the reason written down.
- Out of time, out of money, a crash or a hang of the agent is a failure of the agent.
- A failure of the place (the container did not start, the model's API was down for all) is run again for both agents. The signs are fixed before. If more than 5% of the runs fail so, the whole comparison is run again.

## What is measured

| Measure | How |
|---|---|
| Success rate | right runs / all runs, each task with the same weight |
| Cost for each task done | the cost of all runs, failed ones too / the number of right runs |
| Time | from the instruction to the agent's end; for each task the middle value of its runs |
| To explain a difference | model calls, tokens of each sort, share read from the cache, summaries, retries, tool errors |

- **Cost comes from tokens and one price table**, the provider's public one of the day, the same for both agents. The tokens are the four sorts the API reports: input, written to the cache, read from it, and output. Every call counts, also a helper model's.
- **Both run with an API key, never with a subscription login.** Each agent has a key of its own, and the sum is checked against the provider's usage report. A gap above 2% is explained before the result counts.
- The cost Claude Code states itself is noted and not used: it is an [estimate](evidence/brain-methods.md#comparing-agents).

## The same conditions

- **Model:** the same exact model id, effort, largest answer and window. No other model as a fallback, no fast mode.
- **Claude Code** as a bot runs it: one exact version, in a clean home, its usual tools and prompt, without a person's settings, memory or plugins. Updates are off.
- **Adam:** one commit of this repository, with the LLM brain and the MICA connection.
- **Place:** a new MICA computer for each run, from the same image, with the same CPU, memory and disk. Memory has a guaranteed amount and a hard limit three times as high.
- **Where each runs:** Claude Code inside the computer, Adam's brain outside, as each will be used. The key is in no computer: the door puts Claude Code's in ([engines](plugins.md#engines-that-act-by-themselves)).
- **Network:** the same allowed hosts, which are package mirrors only. Web search and fetching are off for both.
- **Text:** the same instruction, word for word, and the same file of house rules.
- **Limits:** the same for both on each task: three times the time and the cost of the middle pilot run.
- **Order:** the two agents run a task at the same hour, in random order, over at least three days. At most four runs at once on a machine.

## How many runs

- **Pilot:** 10 scored tasks, 2 runs each. It finds broken tasks and gives the cost of the whole. Its runs do not count. The owner sets the budget from it before the main run.
- **Main run:** 60 tasks, 5 runs for each agent, 600 runs.
- **Chance.** Runs of one task are alike, so the task is the unit: for each task the difference of the two success rates, then the mean of these, with a 95% lower bound (one-sided, from the spread between tasks). The cost ratio gets a range by drawing tasks again 10,000 times.
- **No looking in between.** The rule is applied once, after all runs. More runs are not added because the result is close.
- 60 and 5, because with them an Adam that is truly as good passes the success rule about 87 times in 100, and one that is 10 points worse about 5 times in 100. The [simulation](evidence/brain-methods.md#how-often-the-rule-for-moving-gives-the-right-answer) and its guesses are in the report. Its guesses are checked against the main run.

## The rule

The bots may move when all of these hold. The numbers are a proposal; the owner can change them until the main run starts.

| Rule | Number | Why this number |
|---|---|---|
| Success | the lower bound of the difference is above -10 points | "about as good". Less than 10 points could not be told from chance with 600 runs |
| No weak kind | in no kind of task is Adam more than 30 points behind | a mean can hide a kind of work that does not go. An Adam that is truly as good passes this 97 times in 100; at 20 points it would be 86 |
| Cost for each task done | at most 1.10 times Claude Code's | "about the same". An Adam that truly costs 1.2 times passes about 4 times in 100 |
| Time | the middle of the tasks' time ratios is at most 1.5 | nobody waits at a bot's elbow, but twice as slow would be noticed |
| Stability | every [stability test](failure.md#what-has-to-pass) passes | a lost piece of work is worse than a slow one |

- All of it together is strict: an Adam that is truly as good, for the same money, passes the first three rules about 74 times in 100. We prefer a needless second run to moving the bots to something worse.
- When it fails, the brain is mended on the practice tasks and the main run is done again. After a second failure a third of the scored tasks is replaced, so that nothing is fitted to them.
- The result is published here with the tables, the versions and the task list, whether it passes or not.
- A new model or a new major change of the brain needs a new comparison.

## Moving the bots

- One bot first: the one of [step 3](order.md#the-steps). Then three, then groups of at most a quarter of what is left. Each group works for 7 days before the next one starts.
- A bot moves by one setting in garam and goes back by the same one. What it has in work is finished where it was started.
- A bot that needs a screen, a browser or an approval does not move in v0.1.0.
- A moved bot goes back, and the next group waits, when one of these holds:
  - a piece of work is lost or done twice;
  - a person has to restart it;
  - over the 7 days, more than 1.25 times as much of its work is sent back to it as in the 4 weeks before, and at least three pieces more;
  - its cost for each finished piece of work, by the same price table, is above 1.25 times that of the 4 weeks before.
- 1.25 and not 1.10, because a bot's daily work varies more than fixed tasks do.
- The old way stays ready for 14 days after the last bot has moved. Then it is deleted.

## Rationale

- [ADR 0017](adr/0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md): a comparison before the move, and why stability blocks and speed does not.
- Claude Code is the measure because the bots run on it now.
- Public results of other people were rejected as a basis: they measure another place, version and limit, and the place alone can shift a score by [6 points](evidence/brain-methods.md#comparing-agents).
- One run for each task was rejected: it cannot tell a weak agent from bad luck.
- A model as judge was rejected: it adds its own errors, and these tasks have an end state that can be checked.
- Public tasks may be known to the model. Both agents use the same model, so neither gains.

## Open questions

- Whether Harbor runs a MICA computer as its environment and lets Adam work from outside: tried first in [step 4](order.md#the-steps). If not, a small runner of our own reads the same task folders.
- What the main run costs: the pilot.
- Whether other providers' models are compared too: when a bot is to use one.
