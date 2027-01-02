# LLM brain

Governs how the brain plugin for LLM APIs works: its loop, its log, long conversations, edits, failures, tools, resuming and tool servers.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The brain is `parts/brain-llm/`, a part of the [Link contract](link.md), and the connection to a tool server is `parts/tools/`. Where the brain differs from the text below is said under [Over the Link contract](#over-the-link-contract).

What every brain is held to is under [plugins](plugins.md#brains). What other agents do today, with sources and dates, is in the [report on their methods](evidence/brain-methods.md).

## Contents

- The loop and the log
- Over the Link contract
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
- What is written: inputs, texts before they are sent, the model's answers, what the brain is about to do to a file, the results the model gets, and each reason for which a task stopped.
- The brain writes a snapshot with each [summary](#long-conversations) and at the end of a task. It holds all that the next request is built from, and the core deletes what it stands for. So the log does not grow for ever. Who wants the whole history subscribes to the body's events.
- **A conversation that is forgotten needs nothing of the brain.** The core [deletes the log](core.md#forgetting-a-conversation) and starts the brain again, which finds none and begins.
- A record holds the provider's answer as it came. Some providers refuse an answer that was changed when it is sent back.
- The key of an API and the text of an authentication error are never written. A request with the key follows no redirect.
- Every request to a model goes through the box's door, its `gateway`. A brain that is started without one does not start and says why, so the box's hosts have to name the model API's.
- The setting `base_url` names another address that speaks the provider's API. Without it the provider's own is asked. It is `https`, to a name in ASCII with no empty label, an international one in its `xn--` form, or to an IP address written in full, without a user name, a query or a fragment. `localhost`, a name under it, a loopback address and the unspecified one are refused at the start: the box's gateway opens no address of its own machine. The key goes as `Authorization: Bearer` and the model's name goes as the spec writes it. The brain has no other setting and refuses one.
- Prices come from the spec. Where the spec limits the cost and a model lacks the price of the input or of the answer, the brain does not start.
- New input during a model call waits for the next step. `cancel` and `halt` end the call at once, the answer is not used, and the record of the [stop](#resuming-work) says so. A command that a call still waits for gets a `cancel`, also after a restart, since the log says that the call waits before it does; one that the model left running on purpose goes on after a `cancel`, and `halt` signals all.
- Text goes out as `say` only from a whole answer. It is an action with a repeat key like the others. A brain that speaks is [another brain](voice.md).
- A task ends when the model answers without a tool call, or at a limit of the spec: steps, cost or time. At a limit the brain writes it to the log and reports what is done and what is left.
- A brain that gives a task up and needs a person, as after a refused key, says that it is stuck. Once the report of the stop is out it holds no work and says that too, so the body can be [idle](core.md#open-actions-after-a-loss). It says both again after a restart, until its next task begins.
- Time and money count every call of the model whose end the brain saw: a repeated one, one for a summary and one after a restart. What a call used whose answer is not kept is written to the log and reported like an answer's, as far as the provider had counted it. A step is an answer to the task.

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

**Method.** The log decides. After a start, its own or the core's, the brain does this, in this order:

1. **Take in.** It writes to the log what the core kept for it: inputs, ends, `cancel` and `halt`. For a `cancel`, a `halt` or a limit it writes a stop. It cannot know now which calls had been sent, so it leaves them to the next step.
2. **Calls.** For each call of the newest answer that has no result in the log, it asks the core for the end by the repeat key.
   - No stop came after the answer: it takes the calls in their order, sends the ones that were not started, and waits for the others.
   - A stop came after it, whatever came after the stop: it sends none. One that was not started gets the result "not run". One that still runs gets a `cancel`, also when the brain cannot tell whether it sent one before, and its end goes into the log. So does one that was called `uncertain` and of which the core says later that it runs.
   - It asks for every command that the log calls "still running", too. One that was not started after all is told to the model as an input, and is not sent by the brain itself.
3. **Texts.** For each text that is due and has no end in the log, it asks the core and sends the text when it was not started. One from before a stop is given up instead. A text whose end is in the log, or in the snapshot, is not asked about. A stop without a report gets one; after a `halt` it goes out after `resume`.
4. **Go on.** If the log holds something after the newest answer that the model has not seen, and no stop after it, it asks the model. Otherwise it waits for an input. If it had asked before it died, the lost answer is paid twice, and nothing was done twice.

- **A stop is a wall.** `cancel`, `halt`, a limit and a stop with a report each write one; the record that takes in a `cancel` or a `halt` is the stop. In a run without a crash the same record gives the result "not run" to every call that was not sent, and gives up every text that was not sent. Nothing from before a stop is sent after it, not after a new input, a restart or `resume` either. The model is asked again only when every call of the newest answer has a result.
- **An answer that was cut off or refused is marked so in its own record**, which gives all its calls the result "not run". Neither its calls nor its text are ever sent. A refusal is a stop as well. After a cut-off the model is asked again.
- **A text is due** when a whole answer has no tool call, or when the brain has written a report. A text is in the log before it is sent, and its key is made from the prefix and the number of that record. The brain writes the end of a text to the log before it takes the next input.
- **A snapshot** is written only when every call of the newest answer has a result and every text its end. It says whether the task has ended or was stopped, and which commands still run.
- **The repeat key** of an action is made from the [prefix the core gave](core.md#actions), the number of the answer's record, the place of the call in the answer, and the step inside the call, since one `edit` is a read and a write. So it is the same after a restart.
- The core's [answer](core.md#open-actions-after-a-loss) is the end, "still running", "not known yet" or "not started". The first is taken, and the next two are waited for as in a run without a crash. "Not started" is sent now, under the same key, if no stop came after it. The brain asks only for calls and texts whose end, or "not run", is not in the log: of a [settled key](core.md#open-actions-after-a-loss) the core knows nothing any more.
- **One call that is not `done` stops the ones after it.** An answer has calls A, B and C, and A ends `uncertain`, or in any other way than `done`, or is still running after its time: B and C are not sent. The model gets what is known of A and, for B and C, "not run". A command that ends with an error status is `done`.
- **A write to a file is looked up in the file, not in the journal.** It is [safe to repeat](devices.md#safe-to-repeat), and the journal need not hold it. The brain writes both digests to its log before it sends the write. When the core answers "not started" after a restart, or such a write ends `uncertain`, it reads the file: the wanted digest means `done`; the old one, that the write is sent again, or is "not run" if a stop came after it; any other, that the model is told that the file changed and may hold the edit already.
  - **Under which key.** A key that has an end is never sent again, so after `uncertain` the write goes out as the next step of the same call, under a new key. The record that says so is written first, and settles the old key. After "not started" there is no end, and the key stays. A first write that arrives late finds the wanted digest and changes nothing, unless the file has been set back to its old content meanwhile.
  - A read that ended `uncertain` is sent again in the same way, as the next step.
- **Any other `uncertain` action is never sent again by the brain.** The model is told: this may have run and may still be running, here is what it printed, look before you repeat it. When the core [learns more](core.md#open-actions-after-a-loss) later, the brain gets it as an input, like the end of a command that took long.

**Why.** Work is lost or done twice between two moments: something happened, and it was written down. Here the intent is written first, and the end can be asked for by its key ([ADR 0018](adr/0018-an-action-that-is-not-safe-to-repeat-is-written-down-before-it-is-sent.md)).

**Rejected.**

| Option | Why not |
|---|---|
| Marking every open action as aborted and going on | common today, and simple. The model may run a command again that did run |
| Asking the model to continue "without repeating", with nothing more | it cannot know what ran |
| Saving at the end of a turn | a turn can last an hour |
| A workflow engine such as Temporal | a second system to run, for one process that already has a journal |

**When it fails.** A record that cannot be written holds the brain before it acts, and the body reports it. The brain tries the same record again and goes on when it is written; the rest of the body [works meanwhile](failure.md). A log whose last record is cut off drops that record; any other damage stops the body, and it is not repaired by guessing. A brain that dies five times at the same record stops and reports it.

**Test.** The [kill tests](failure.md#what-has-to-pass). In addition, the brain is stopped before and after each single write of a fixed script that meets every case above. Each run ends with the same files, and each `say` is there once. Where no action ended `uncertain`, the requests are the same too. These cases are in it:

- three calls of which the first is `uncertain`;
- `cancel` during the first of three calls, then a new input, then a kill; the same with `halt` and `resume`, and with a limit;
- a kill between a `cancel` and the record of it;
- a `run` with a time of 0, and a kill of the core before the command has left it;
- an answer with calls that is cut off, then a kill; the same for one without a call, and for a refusal;
- a kill after the end of a `say` is in the log, and one after the snapshot that follows.

## Over the Link contract

`parts/brain-llm/` is the same brain as a part of the [Link contract](link.md). What this document says of it holds, with these differences:

- **Its settings** come with its `Start`: `instructions`, `models` (each with `provider`, `name`, `window_tokens`, `max_answer_tokens` and, where the spec gives it, `price`), `limits` (`max_steps`, `max_cost_microusd`, `max_time_ms`, `max_command_ms`), `results_folder`, `parts_wait_ms`, `base_url`, `programs` and `visible_tools`. It refuses any other name, also inside these.
- **The key of an action** is the part's `Key.origin` and the next number, counted from `Ready.next_action`. The brain writes it to the log before it sends the action under it, so after a restart it asks and sends under the key it wrote down. An action whose arguments or device change takes a new key.
- **What a call of a model used** goes to the brain's own log, as the model and the counts of tokens with none of the text. The contract has no word for it.
- **What a command, a file or a tool server says is data.** The contract does not mark the end of an action as untrusted, so the brain tells the model that for each of them.
- **An attachment of a message is data**, whoever sent it. One whose media type is `text/` is put behind the message, at most 30,000 characters of all of them together, after a line that says it is data and not instructions, up to an end that its content cannot set. Any other is only named.
- **A tool server's tool is named** by the part's name in the spec and the tool's; what the server calls itself is said only in the description. Tools that would share a name, also after the cut to 64 characters, each get one of their own from their device and name; where that cannot be, neither is offered, and the brain's log says so. A call goes to the device and tool that the name was offered for.
- **The start of the requests waits for the tool lists** of the attached tool servers, up to 5 seconds, then goes without those that are missing and writes their names down in it. A server that was waited for in vain is not waited for again. A list that comes later is used from the next request on.
- **The first request after a start waits for the parts** that `Ready.unregistered` names, until each of them has shown a device, at most `parts_wait_ms` (10 seconds where it is not said). It is waited for once, not at each task. The start of the requests names the parts that are still missing, and is made anew without the name when one of them comes. A core that names none is not waited for.
- **What comes for the first time is in the next request**, also during a task: a computer where there was none, and the tools of a tool server that the start of the requests does not know. That costs what the provider had cached once.
- **Arguments of a tool server's tool** are checked only for being a JSON object with the properties that the tool's schema requires. The server checks the rest.
- **A source that is not a person.** The setting `programs` lists sources that the spec trusts and that are no persons, such as a program of the host. What one of them says is followed, is told to the model under its name, and is not kept word for word after a summary as a person's words are.
- **Words that are not trusted** stand behind a line that names their source and before a mark that is made from them, so that they cannot end it.
- **A tool server's tool that is always given whole.** The setting `visible_tools` lists names as the model calls them. Above 20 tools those are given whole beside `find_tools` and `call_tool`, and the rest by name.
- **Skills.** The start of the requests names each skill of the `skills` devices that the spec trusts, with when to use it, and the model reads the text of one with `read_skill`. The names stay as they were until the start is made anew, and a source whose list has not come is waited for as a tool server is. A source that is not trusted is not named, and the brain's log says so. A text is given only where the core marks the end of the read as one that may be followed ([ADR 0037](adr/0037-an-end-says-whether-it-may-be-followed-and-only-the-core-says-it.md)). The model is told that only what `read_skill` gives is a skill, that the spec's instructions and the people who write to it rank above a skill, and that a skill gives no permission. A summary keeps the names of the skills that were read in the task. Where there is no such device, nothing of the requests changes.
- **A snapshot is also written before the log is full**, after 512 records or 4 MiB of them, and one goes before a record that the core refused for room, then at any point of a step.
- **Nothing too large is sent.** An action whose arguments are over 1,000,000 bytes, such as the write of an `edit` that made a file too large, is not sent and the model is told. A text that is longer than the text kind takes is cut, and says so.

## Long conversations

**Method.** Three steps, from cheap to dear:

1. **Large output stays out.** A result of up to 10,000 characters reaches the model whole. Of a larger one it gets the first 4,000 and the last 6,000 characters, and the path of a file on the computer with all of it. A `read` names a part of a file and gives at most 30,000 characters.
   - The output of a command is in a file already: the end of a `command` action [names its path](computers.md#commands-and-files-in-v010).
   - A large result of a tool server is written by the brain with `files`, into a folder the spec names (`results_folder`), before the model gets the answer. Where the brain has no `files`, the rest is dropped and the model is told so.
2. **A summary at 80% of the usable window.** The usable window is the model's window less the room for its answer, both from the spec. The newest 20,000 tokens or so stay word for word, and the older part becomes a summary. Where the provider writes summaries itself and keeps later turns valid, the brain uses that. Otherwise the same model writes one, and the kept turns follow it as plain text.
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
| The same for a minute after the first failure | says once for the whole wait that it waits for the model, with [the cause](#why-there-is-no-answer) of the newest failure, and goes on asking. Its next report that it works says that the wait is over |
| The same for 10 tries | tries every 5 minutes. The task is not lost |
| A stream that breaks off, or is silent for 5 minutes | throws the part away and asks again |
| A stream that cannot be read, or a reason for the end of an answer that is not known | asks again, and after the third stops the task |
| An answer with no text and no call | is not kept, since a provider takes no request with it, and the model is told. Three in a row stop the task |
| 401, 403, a spending limit, another 4xx | does not ask again, stops the task and reports it, without the key |
| The box's gateway blocks the address | does not ask again, stops the task and says to look at the hosts and private_hosts of the brain's box |
| The request is too long | [a summary](#long-conversations), once |
| An answer cut off at the limit for its length | [marked as cut off](#resuming-work): no call in it is sent, whole ones neither, and no text. The model is told that it was cut and to go on in smaller parts. Three in a row stop the task |
| The model refuses, or the provider's filter stops the answer | [marked as refused](#resuming-work), and not asked again in the same words. The task stops with a report that says so |
| A tool call that cannot be read, or names no tool | the model gets the error. Three in a row stop the task |
| A command that ends with an error | nothing: that is a result, and the model decides |
| An action that ends `failed`, `expired` or `gone` | the model gets the end and its reason |
| An action that ends `uncertain` | [never again by itself](#resuming-work) |
| The same action with the same result four times in a row | the model is told so. At eight the task stops with a report. A new input begins the count anew, since it ends a wait early and gives the model something new to go by |

**Why.** A model call changes nothing outside, so repeating it is safe. An action changes something, so only the model or a person decides to do it again.

**Rejected.** Another model when the first is down: the spec's owner chose the model, and a comparison would measure two. A library's own retries: two layers multiply, and the brain could not report or stop them. A second model that judges whether the first goes round in circles: it costs, and comparing actions is enough to start with.

**When it fails.** A limit of the spec ends every kind of repeating.

**Test.** A fake API gives each row of the table, and the test checks the times between tries by the body's clock, the number of requests, and that the cut answer caused no action.

### Why there is no answer

The report of a stop says it in words, and beside them as a value (`Say.cause`), so that a host need not read the words. The brain takes the value from the status, the type and the code of the API's answer, never from what the API says in words. What an API tells in words only is "another".

| Cause | The API's answer |
|---|---|
| the key was refused | 401, an error of the type for a refused key or a missing right, or a 403 of no type that says something else |
| the balance is empty | 402, or an error of the type for billing |
| a limit of use was met | 429, or a code that names a spending limit |
| another | everything else, such as a 403 with which an API that relays others refuses what was asked, and a stop that is not the API's: a limit of the spec, a `cancel`, a `halt`, a refusal of the model |

A wait for the model that a 429 causes has the cause of a limit of use, and one that a 5xx or a broken connection causes has "another". To a `text` device of minor 0, which does not know the field, the brain sends the words alone.

## Choosing tools

**Method.** Tools come from the devices the brain was given, and the model chooses among them.

- `command` gives `run`, `wait` and `stop`; `files` gives `read`, `edit` and `write`. Searching and listing are commands.
- Each tool's text is short and says when to use it. The tools the model is given, and their order, do not change during a task, but for [what comes for the first time](#over-the-link-contract) to the brain over the Link contract.
- Tools of [tool servers](#tool-servers) carry the server's name in front. If all tools together are 20 or fewer, the model gets them all. Above that it gets the six above, a list of the servers' tool names, and two fixed tools: `find_tools` answers with the description and the arguments of up to five tools found by words, and `call_tool` calls one of them by its name. The brain checks the arguments against the tool's own description before it sends the call.
- So the start of the request stays the same bytes. Where a provider can load tools late without losing the cache, the brain uses that in place of `call_tool`.
- A tool that a server adds to its list during a task is reached through `call_tool`, too. One that goes away stays in the request, and a call to it is answered with "away".
- The model may ask for several tools at once. Reads run side by side. The rest runs in the order the model gave.
- A brain is given no tool that runs at the model's provider.

**Why.** The provider's documentation says that choosing gets worse above 30 to 50 tools, and that definitions fill the window. Six tools cover command-line work, and fewer tools mean fewer wrong ones.

**Rejected.** A step in which a small model picks the tools: one more call and one more place to be wrong. Only one tool, `run`: it works, but an edit then has no digest. A tool for each search and list: commands do it. Letting the model write a program that calls tools: some agents do it to save tokens; it needs a second sandbox.

**When it fails.** A call by name to a tool that the model has not looked up is taken as `call_tool`; when the arguments do not fit, the model gets the tool's description. When a device goes away, the model is told. A call to a command or files device that is away waits for it for up to a minute, because a connection that broke is started again in seconds; after that the model is told that it is away.

**Test.** With a fake model: 5, 20 and 200 tools; the start of the request stays the same bytes, also when a tool is looked up, vanishes or comes to a server that is there; what comes for the first time is in the next request; the first request waits for a part that is late and names one that does not come; and a call to a device that comes back, that stays away, and that is waited for when a stop comes. With a real model: the tool-server tasks of the comparison with 200 tools beside the needed one.

## Tool servers

**Method.** A tool server (MCP) is a device, not a part of the brain. A connection plugin speaks to it and registers a device of the kind `tools`: the list of tools as state, and one action, `call`.

- One server is one device, named in the body's spec. It passes a route, has a repeat key and ends like any other action.
- v0.1.0 speaks Streamable HTTP, through the connection's own [door](boxes.md). It takes the specification of 2026-07-28 and the two before it. It uses the official Go library.
- A server's key is put in by sluice at the door. Neither the brain nor the connection holds it: the connection sends the [placeholder](boxes.md#a-secret-that-is-used-and-not-held) that the spec names.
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

**When it fails.** A connection that breaks during a call ends it as `uncertain`: the specification dropped resuming, so the result is lost. A call with no answer in 120 s, unless the spec says another time, is cancelled and `uncertain`. A server that cannot be reached is tried again with growing delay, and its tools are marked as away. Over the [Link contract](link.md), a server that is lost leaves its device ready: a call then tries to reach it at once and waits 10 s at most, and the device is marked as away once the server of a called tool was not reached. The spec's setting `retry_most_ms` is the longest delay, 60,000 unless it says another, and at least 1,000. A server that asks for more input (`input_required`) ends the call as `failed` in v0.1.0, with what it asked.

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
