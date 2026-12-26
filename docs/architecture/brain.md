# LLM brain

Governs how the brain plugin for LLM APIs works: its loop, its log, long conversations, edits, failures, tools, resuming and tool servers.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. Nothing described here is built.

What every brain is held to is under [plugins](plugins.md#brains). What other agents do today, with sources and dates, is in the [report on their methods](evidence/brain-methods.md).

## Contents

- The loop and the log
- Resuming work
- Long conversations
- Changing files
- When something fails
- Choosing tools
- Tool servers
- Rationale
- Open questions

## The loop and the log

One step of the brain:

1. Take the new inputs and the ends of actions, and write them to the log.
2. Ask the model, with a request built only from the log and the body's spec.
3. Write the model's whole answer to the log, tool calls and [use](boxes.md#the-key-of-a-model-api) included.
4. Send the actions the answer asks for.

- **The log is the brain's state**: a snapshot and the numbered records after it. The core [keeps it](core.md#inputs-and-the-brains-state), never reads what a record says, and answers a write only when it is on the disk. The brain waits for that answer before the next part of the step.
- With each record the brain names the inputs and the ends it holds, so that the core can let go of them.
- What is written: inputs, the model's answers, what the brain is about to do to a file, the results the model gets, and each reason for which a task stopped.
- The brain writes a snapshot with each [summary](#long-conversations) and at the end of a task. It holds all that the next request is built from, and the core deletes what it stands for. So the log does not grow for ever. Who wants the whole history subscribes to the body's events.
- A record holds the provider's answer as it came. Some providers refuse an answer that was changed when it is sent back.
- The key of an API and the text of an authentication error are never written.
- New input during a model call waits for the next step. `cancel` and `halt` end the call at once, the answer is not used, and a record says so.
- Text goes out as `say` only from a whole answer. It is an action with a repeat key like the others. A brain that speaks is another brain.
- A task ends when the model answers without a tool call, or at a limit of the spec: steps, cost or time. At a limit the brain writes it to the log and reports what is done and what is left.

### Commands that take long

- **`run` waits for a time, not for ever**: 120 s, and the model can name another, from 0 to 10 minutes. When it is over, the command goes on. The model gets "still running", the output so far, and a handle.
- With the handle the model can `wait` again or `stop` the command. With a time of 0 it starts a server or a long build and goes on at once.
- A new input ends the waiting too, so a person is never held up by a command.
- The end comes later as an input of its own, with the last part of the output. It starts a step also when the task had ended meanwhile, but not after `cancel`, `halt` or a limit: then it is written down and the model gets it with the next input.
- The handle stands for the repeat key, so it is good after a restart. The spec limits how long a command may run at all, 2 hours unless it says otherwise; then the brain stops it and says so.
- When the time ran out for one call of an answer, the calls after it are "not run", as [below](#resuming-work). A `run` with a time of 0 does not hold up the next call.

**Rejected.** Waiting until the end: a server never ends, and the model could never call `stop`. Ending the command when the time is over: a long build would have to be started again. Telling the model of the end only when it asks: it would have to ask again and again.

**Test.** A command that never ends, one that ends after the time, one that ends after the task, an input during the wait, a restart of the brain between the time and the end, and `stop` on a command that has just ended.

## Resuming work

**Method.** The log decides. After a start the brain reads it and takes the first row that fits:

| The log shows | What the brain does |
|---|---|
| a stop (`cancel`, `halt`, a limit, or a stop with a report) and no new input after it | makes sure, as in the third row, that the report went out, takes the ends of open actions into the log, and waits for input. It does not go on with the stopped task by itself, after `resume` neither |
| the newest answer has tool calls, and not all have a result, whatever else came after it | takes the calls in their order: a result in the log stands, "still running" and "not run" too; for each other call it asks the core for the end by the repeat key. Then it asks the model |
| the newest answer has no tool call | asks the core for the end of its `say`, and sends it when it was never seen. Then it asks the model if an input, or the end of a command, came after the answer, and else waits for input |
| anything else: an input, the last result of an answer, a snapshot made by a summary | asks the model. If it had asked before it died, the lost answer is paid twice, and nothing was done twice |

- A snapshot carries the same facts as the records it stands for: whether the task has ended or was stopped, and which actions are open.
- **The repeat key** of an action is made from the number of the answer's record, the place of the call in the answer, and the step inside the call, since one `edit` is a read and a write. So it is the same after a restart.
- The core's [answer](core.md#open-actions-after-a-loss) is the end, "still running", "not known yet" or "never seen". The first is taken, the next two are waited for as in a run without a crash, and "never seen" is sent now, under the same key.
- **One call that is not `done` stops the ones after it.** An answer has calls A, B and C, and A ends `uncertain`, or in any other way than `done`, or is still running after its time: B and C are not sent. The model gets what is known of A and, for B and C, "not run". A command that ends with an error status is `done`.
- **A write to a file is looked up in the file, not in the journal.** It is [safe to repeat](devices.md#safe-to-repeat), and the journal need not hold it. The brain writes both digests to its log before it sends the write. After a restart, or when such a write ends `uncertain`, it reads the file: the wanted digest means `done`; the old one, that the write is sent again; any other, that the model is told that the file changed and may hold the edit already.
- **Any other `uncertain` action is never sent again by the brain.** The model is told: this may have run, here is what it printed, look before you repeat it.

**Why.** Work is lost or done twice between two moments: something happened, and it was written down. Here the intent is written first, and the end can be asked for by its key ([ADR 0018](adr/0018-an-action-that-is-not-safe-to-repeat-is-written-down-before-it-is-sent.md)).

**Rejected.**

| Option | Why not |
|---|---|
| Marking every open action as aborted and going on | common today, and simple. The model may run a command again that did run |
| Asking the model to continue "without repeating", with nothing more | it cannot know what ran |
| Saving at the end of a turn | a turn can last an hour |
| A workflow engine such as Temporal | a second system to run, for one process that already has a journal |

**When it fails.** A record that cannot be written holds the brain before it acts, and the body reports it. The brain tries the same record again and goes on when it is written; the rest of the body [works meanwhile](failure.md). A log whose last record is cut off drops that record; any other damage stops the body, and it is not repaired by guessing. A brain that dies five times at the same record stops and reports it.

**Test.** The [kill tests](failure.md#what-has-to-pass). In addition, the brain is stopped before and after each single write of a fixed script that meets every row of the table above. Each run ends with the same files, and each `say` is there once. Where no action ended `uncertain`, the requests are the same too. One case has three calls of which the first is `uncertain`.

## Long conversations

**Method.** Three steps, from cheap to dear:

1. **Large output stays out.** A result of up to 10,000 characters reaches the model whole. Of a larger one it gets the first 4,000 and the last 6,000 characters, and the path of a file on the computer with all of it. A `read` names a part of a file and gives at most 30,000 characters.
   - The output of a command is in a file already: the end of a `command` action [names its path](computers.md#commands-and-files-in-v010).
   - A large result of a tool server is written by the brain with `files`, into a folder the spec names, before the model gets the answer. Where the brain has no `files`, the rest is dropped and the model is told so.
2. **A summary at 80% of the usable window.** The usable window is the model's window less the room for its answer. The newest 20,000 tokens or so stay word for word, and the older part becomes a summary. Where the provider writes summaries itself and keeps later turns valid, the brain uses that. Otherwise the same model writes one, and the kept turns follow it as plain text.
3. **What must not be lost is not left to the summary.** After it the brain adds, from the log: the task word for word, every later input of a person word for word (above 20,000 tokens the oldest of these are cut), the files changed so far, the open actions and the uncertain ones.

- The summary says: the goal, what was decided and why, what was tried and failed, what is left, and the next step.
- Between two summaries the start of the request never changes, so the provider's cache holds.
- A summary is written as a [snapshot](#the-loop-and-the-log), and the records before it are deleted.

**Why.** Every agent we read keeps a summary and a recent part. What gets lost is an early instruction, so those are copied and not summarised. 80% leaves room for one large step before the window is full.

**Rejected.**

| Option | Why not |
|---|---|
| Clearing old tool results step by step | each time breaks the cache, and a cached token costs a tenth or less |
| Starting to summarise at half of the window | more summaries, each one a loss and a cost |
| Always the largest window, with no summary | dear, and quality falls as a conversation grows, by the provider's own words |
| A cheaper model for the summary | it reads the whole conversation without the cache, and its mistakes stay |
| A search index over the old conversation | one more part to run; what matters is copied, and the files are there |

**When it fails.** If no summary comes after two tries, the brain drops old tool outputs, oldest first, and keeps the calls. If the provider says the request is too long, the brain summarises once and asks again. Two summaries with less than 10% gained between them stop the task with a report, so that it does not go round for ever.

**Test.** With a fake model: a script three windows long, with an instruction in its first input that is checked at the end; a summary call that fails; one output larger than the window; a kill during the summary. With a real model: the long tasks of the [comparison](comparison.md#the-tasks).

## Changing files

**Method.** The model gets two tools.

- `edit`: a path, the old text and the new text. The old text must be in the file exactly once, or the model says "all". Nothing is guessed: spaces count.
- `write`: a whole new file, or a whole replacement. For a new file the brain says `absent` in place of the old digest, so a file that someone else made meanwhile is not overwritten.

The brain reads the file, makes the new content, and sends a write to `files` that names the digest of the content it saw and of the content it wants. The receiver changes the file whole or not at all.

- The model has to have read a file, or the part it changes, in this task. An `edit` whose old text matches the file as it is now goes through.
- Line endings and the file's rights stay as they were. A new file belongs to the user the commands run as.
- A path that passes a symbolic link is refused, and the model is told where the link leads.
- The answer to the model is a short diff.

**Why.** Exact replacement works with every model that calls tools, it can be checked, and its errors are plain. The digests make a repeat harmless and catch a change by someone else.

**Rejected.**

| Option | Why not |
|---|---|
| A patch format | OpenAI's models are said to be used to theirs; others write wrong context lines. It can come as a second tool for one provider when the comparison shows a gain |
| Matching with ignored spaces or by likeness | it can change the wrong place, and nothing shows it |
| Line numbers | wrong after the first edit |
| The whole file each time | dear for a large file, and it drops lines |
| Only commands such as `sed` | no check that the file is still the one the model saw. The model may still do it |

**When it fails.** No match: the model gets the nearest lines of the file. Several matches: it gets their number and lines. The digest is another one: it is told that the file changed and gets it again. After three failures on one file in a row it is told to read the file again or to write it whole.

**Test.** Cases with tabs, CRLF, no newline at the end, a match at both ends, two matches, a file without write right, a new file where one is already, a path through a link, a file changed in between, and a kill between the write and its answer. The `files` suite tests the digests on both devices.

## When something fails

**Method.** What to do depends on where it failed.

| Failure | What the brain does |
|---|---|
| The model's API: no connection, time-out, 408, 409, 429, 5xx | asks again after the time the API names; else 0.5 s, doubled up to 60 s, with a random part. The provider's word on whether to retry wins |
| The same for 10 tries | reports "waiting for the model" and tries every 5 minutes. The task is not lost |
| A stream that breaks off, or is silent for 5 minutes | throws the part away and asks again |
| 401, 403, a spending limit, another 4xx | does not ask again, stops the task and reports it, without the key |
| The request is too long | [a summary](#long-conversations), once |
| An answer cut off at the limit for its length | no call in it is sent, whole ones neither. The model is told that it was cut and to go on in smaller parts. Three in a row stop the task |
| The model refuses, or the provider's filter stops the answer | not asked again in the same words. The task stops with a report that says so |
| A tool call that cannot be read, or names no tool | the model gets the error. Three in a row stop the task |
| A command that ends with an error | nothing: that is a result, and the model decides |
| An action that ends `failed`, `expired` or `gone` | the model gets the end and its reason |
| An action that ends `uncertain` | [never again by itself](#resuming-work) |
| The same action with the same result four times in a row | the model is told so. At eight the task stops with a report |

**Why.** A model call changes nothing outside, so repeating it is safe. An action changes something, so only the model or a person decides to do it again.

**Rejected.** Another model when the first is down: the spec's owner chose the model, and a comparison would measure two. A library's own retries: two layers multiply, and the brain could not report or stop them. A second model that judges whether the first goes round in circles: it costs, and comparing actions is enough to start with.

**When it fails.** A limit of the spec ends every kind of repeating.

**Test.** A fake API gives each row of the table, and the test checks the times between tries by the body's clock, the number of requests, and that the cut answer caused no action.

## Choosing tools

**Method.** Tools come from the devices the brain was given, and the model chooses among them.

- `command` gives `run`, `wait` and `stop`; `files` gives `read`, `edit` and `write`. Searching and listing are commands.
- Each tool's text is short and says when to use it. The tools the model is given, and their order, do not change during a task.
- Tools of [tool servers](#tool-servers) carry the server's name in front. If all tools together are 20 or fewer, the model gets them all. Above that it gets the six above, a list of the servers' tool names, and two fixed tools: `find_tools` answers with the description and the arguments of up to five tools found by words, and `call_tool` calls one of them by its name. The brain checks the arguments against the tool's own description before it sends the call.
- So the start of the request stays the same bytes. Where a provider can load tools late without losing the cache, the brain uses that in place of `call_tool`.
- A tool that comes during a task is reached through `call_tool`, too. One that goes away stays in the request, and a call to it is answered with "away".
- The model may ask for several tools at once. Reads run side by side. The rest runs in the order the model gave.
- A brain is given no tool that runs at the model's provider.

**Why.** The provider's documentation says that choosing gets worse above 30 to 50 tools, and that definitions fill the window. Six tools cover command-line work, and fewer tools mean fewer wrong ones.

**Rejected.** A step in which a small model picks the tools: one more call and one more place to be wrong. Only one tool, `run`: it works, but an edit then has no digest. A tool for each search and list: commands do it. Letting the model write a program that calls tools: some agents do it to save tokens; it needs a second sandbox.

**When it fails.** A call by name to a tool that the model has not looked up is taken as `call_tool`; when the arguments do not fit, the model gets the tool's description. When a device goes away, the model is told.

**Test.** With a fake model: 5, 20 and 200 tools; the start of the request stays the same bytes, also when a tool is looked up, comes or vanishes. With a real model: the tool-server tasks of the comparison with 200 tools beside the needed one.

## Tool servers

**Method.** A tool server (MCP) is a device, not a part of the brain. A connection plugin speaks to it and registers a device of the kind `tools`: the list of tools as state, and one action, `call`.

- One server is one device, named in the body's spec. It passes a route, has a repeat key and ends like any other action.
- v0.1.0 speaks Streamable HTTP, through the connection's own [door](boxes.md). It takes the specification of 2026-07-28 and the two before it. It uses the official Go library.
- A server's key is put in by sluice at the door. Neither the brain nor the connection holds it.
- Results and tool descriptions are untrusted, as text of the server.
- **A call is taken as lasting**, and as not repeatable, whatever the server says of itself. The spec can name tools that only read.

**Why.** The brain keeps one way to act, so routes, the journal and halt cover tool servers too. The key stays out of the process that reads untrusted text.

**Rejected.**

| Option | Why not |
|---|---|
| An MCP client inside the brain | calls that pass no route and no journal, and a second door for the brain, which may have model hosts only |
| The provider calls the server | the provider then reaches what the computer may not ([limit](boxes.md#an-organisations-limit-on-internet-access)), and the calls are not ours to stop |
| Servers started as a process (stdio), in v0.1.0 | each needs a box and files of its own. They come when a bot needs one |
| Believing `readOnlyHint` and `idempotentHint` | the specification itself says not to rely on them from an untrusted server |

**When it fails.** A connection that breaks during a call ends it as `uncertain`: the specification dropped resuming, so the result is lost. A call with no answer in 120 s, unless the spec says another time, is cancelled and `uncertain`. A server that cannot be reached is tried again with growing delay, and its tools are marked as away. A server that asks for more input (`input_required`) ends the call as `failed` in v0.1.0, with what it asked.

**Test.** A fake server with a list that changes, a result too large, a broken stream, no answer, an old version of the specification, and a request for input. After a broken stream the server counts one call.

## Rationale

- [ADR 0017](adr/0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md): this brain is what v0.1.0 stands on.
- [ADR 0015](adr/0015-a-brain-that-calls-a-model-api-holds-its-key.md): the key, and why the brain has no tool of its own that runs commands or reads files.
- [ADR 0009](adr/0009-long-term-memory-is-a-device-of-the-body.md): the log is working state. What is to be remembered beyond a task is not kept there.
- The numbers here (80%, 20,000 tokens, 10,000 and 30,000 characters, 120 s, 20 tools, the counts of tries) are first values, near what other agents use. They are changed on the practice tasks of the [comparison](comparison.md#the-tasks), never on its scored ones.

## Open questions

- Which providers beside the first are built: decided with the first bot that needs one.
- Whether a cheaper model for simple steps pays off: after the first comparison.
- Whether an `edit` in a patch format helps OpenAI's models: when such a model is compared.
