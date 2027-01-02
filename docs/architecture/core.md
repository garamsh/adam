# Core

Governs the core of a body: events, delivery classes, time, actions, routes and checkers, approvals, the journal and stop.

**This describes v0.1.0.** From v0.2.0 on the packages start the core that speaks [the Link contract](link.md), which replaces what is said here about the plugin contract. This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The messages are defined in `contract/proto/`. Of the core, `old/core` has the journal, the list of devices, and a program that starts the plugins of a spec through the launcher, keeps their sessions, ends and starts one that hangs, and halts when a plugin asks. That program registers the units of connections once the launcher allows them, starts a brain from what is kept and stores what it writes. It keeps the spec in the journal and has the answers to the `Body` calls for status, halt, resume, configure, say and cancel, and serves that contract on `body.sock` to the core's own user alone: a halt goes to the core on a way of its own, what can be judged of a call without the core is refused before it gets there, and a host reads the events from the disk at its own pace. It keeps what happens to plugins, units, halts, inputs, brains and the spec as events, the last 10,000 and at most 64 MiB of them, none older than 7 days. One that the disk does not take is lost, which its reader is told. The core does not wait for the disk when it keeps one; a read waits for it before it hands an event out, and `say` before it ends `done`. A brain's action passes through it: the core's check, the intent on its disk where the action needs one, the `Act` to the connection, what the connection reports back, `cancel` and `halt` until they are carried out, and the question about open actions after a registration. The core's own device `host.text` keeps the end of a brain's say. When a brain dies, its devices are released to it anew, and what it had sent and had not started is dropped. An event of a device's stream goes from the connection to the brain that holds the device, with the trust that the spec gives that stream. The last event of each stream of the class `state` is told to a brain that starts, and none of them is on the disk. What needs no intent is held in memory only and is gone with the core. Not yet: checkers and approvals.

## Current decisions

### What the core does

- The core is written in Rust. It keeps the list of [devices](devices.md), sends each event along its declared route, and halts.
- Around that: queues, who holds a device, the journal and the supervision of plugins.
- It renews a lease with each connection by heartbeat. A connection that loses the core makes its devices neutral and stops renewing its leases outside.
- It knows no AI, MICA, screen or robot, and of an action's content it reads the device name and the action type, never the arguments.

### Events

- The body's spec says for each stream whether it is trusted, never a connection. Without a word a stream is untrusted, and the output of `command` is untrusted. What is untrusted stays marked from source to brain ([taint](#what-stays-in-the-core-on-every-route)).
- Every event carries: stream, sequence number, when it happened, when it arrived, clock, generation, cause (the events that led to it), source and trust.
- A client sees a gap from the sequence number.
- Exported events use CloudEvents names. The inside does not carry that envelope.
- Large data never travels in an event. The event holds a reference: a [shared memory slot](#large-data) on the same machine, a media stream elsewhere. A slow reader gets the newest frame and cannot hold back the writer.

### Delivery classes

| Class | Rule when the reader is slow | Example |
|---|---|---|
| stop | never queued, own channel | halt, release, the cut-off of an output |
| control | first; only the latest for each device or lease is kept, so it is bounded | lease lost, plugin gone |
| action, result | in order per device, never dropped, sender is told to wait | click, command, its end, a piece of an [output that flows](#an-output-that-flows), `ask`, `say` |
| state | latest value only | pointer position, joint angle, screen frame reference, progress of an action, how far an output got |
| stream | in order, bounded, a gap is marked | what flows in: sound from a microphone, command output |
| log | dropped first, counted | trace |

### Large data

What is too large to be copied stays where the connection wrote it. The connection makes a **pool** of slots in shared memory for a stream of the class `state`, and an event names a slot in it. Any kind can do so: the core looks at no kind and at no byte of a slot.

- **A pool is handed over once**, with its descriptor: from the connection to the core, and from the core to the brain before the first event in it. The core looks at the memory for all readers: it has to be as long as it says, and sealed against another size and against new writers. Otherwise the connection is ended.
- **A brain holds one slot of a stream at a time**, and gets the next event when it has given that back. What comes meanwhile is left out, so the next event is the newest.
- The core holds the newest event itself, for a brain that starts or gets the device. So a pool has a slot for each reader and two more, and the connection finds one to write in as long as the readers read. The registration is answered with the number of readers, which is 1 as long as no [checker](#routes-and-checkers) stands on a route.
- **A slot is the connection's again when nobody holds it.** What a brain held that has ended comes back with its end. A brain that hangs costs its one slot until it is ended, also after its device has gone to another brain.
- A pool never changes. With a new size the connection opens another one, which closes the older. Who still reads in that one reads to the end.
- A host gets no slots and has none, since a network carries no descriptor. Its pictures are bytes in the event.

### Time and recording

- Time comes from the body's clock, not the wall clock, so a test can drive it.
- v0.1.0 has no recorder. A recorder is one more subscriber of the events, and the format to write is MCAP.
- An outside program, a training system included, attaches by these same contracts. Nothing is reserved for it.

### Actions

An action has two parts.

| Part | Holds | Changes |
|---|---|---|
| content | device name, type, arguments, the observation it was decided from | never. It is what a checker sees and what is approved. The core reads only the device name and the action type |
| envelope | run id, device number, epoch, how long it is valid, a key that makes a repeat harmless | written anew by the core when it releases an approved action |

- An epoch is raised for all devices by a halt, for the devices of a brain that is gone, and for those that go to another brain. What was sent before and has not started does not start.
- The answer is accepted, `held` or refused, then progress, then one end: done (with what was really applied), failed, cancelled, expired, `gone` or `uncertain`.
- The content travels as the exact bytes the brain made, so what a checker sees and what is sent are the same.
- **A repeat key names one action for good**, also in the folders of a computer. It begins with a prefix the core gives the brain: random, made with the brain's empty state and kept as long as that state. So a body with a new state, or a second body on the same computer, never meets a folder an older one left under the same key. The prefix is on the core's disk before a brain hears it. The one exception is a body's disk that was copied, or set back to an older state: it gives the same keys out again, and a new command can meet an old folder. Whoever does that starts the body with an empty state.
- An action the core refuses was not sent and is not open. It has no end, and its key may be used again. What the receiver refuses has an end: `failed`, `expired`, `cancelled` for an old epoch, or `gone`.
- An `uncertain` action is never repeated under its key. The brain looks again. Where it finds that the action is still to be done, as with a [write to a file](brain.md#resuming-work), it sends a new one under a new key.
- `uncertain` is an end like the others, so it is written last: only when [nobody can tell](#open-actions-after-a-loss) how the action ended. A report that comes after it is kept as an event and changes no end.

### An output that flows

Speech and the moves of an arm flow out as sound flows in. **Such an output is one action that takes pieces.** The [kind](devices.md#kinds) says which action types do. The action opens the output, and its repeat key names it. It passes the same checks, has the same ends and is cancelled, halted and asked for as any other action. The core and the receivers of the SDKs do so. Of Adam's kinds, `speaker` has such an action type, `play`. No route has checkers yet.

| | Rule |
|---|---|
| Open | The brain sends the action. When it is lasting or not safe to repeat, it has one intent, written before it opens. Its pieces have none |
| Send | Each piece says where it begins and where it ends, in units counted from the start of the output, such as samples or targets. It begins where the one before it ended. Pieces are of the class action: in order, never dropped. The brain may send them right behind the action |
| How far ahead | The device [declares](devices.md#limits-a-device-declares) how many units it takes beyond the last position it reported. The brain waits there. A connection has at most 8 MiB to apply, over all its outputs: the core refuses a piece beyond that, and tells the brain when there is room for it, always after the refusal. A piece that still waits in the core counts too. The device reports its position at the latest when half of that has been applied since the last report |
| End | The last piece says that it is the last. The output ends `done` when all of it is applied. After the last piece the device's limit on time without a command does not count |
| Cut off | The brain cancels the action. The core drops the pieces it still holds and tells the connection on the [halt](#stop) channel, and only then writes the cancel to its disk. The device drops all that it has taken and not applied. The output ends `cancelled` |
| How far it got | Every end that the receiver reports holds the position that was applied, whatever the outcome. For an `uncertain` end the core gives the last position it was told, when it has one |

- **A cut-off names one output, so it raises no epoch**: it voids the speech, not the work of a slower brain, nor what the same brain sent to another device. Pieces that were still on their way belong to an action that is not open, and are dropped. When the action itself is still on its way, the connection does not start it. The brain that sent the output cuts it off, or a plugin with the right to cancel.
- **An output does not outlive what sends it.** When the brain, the core or the link is gone, an output that is not complete is cut off. When the device passes to another brain, every output of the one before is. It ends `cancelled` with its position and a reason of its own, and is never taken up again. The brain sends what is left as a new output.
- **A piece passes the checks of an action.** The core looks whether the action is open and its device still held in the epoch it was sent in. The route's checkers see the exact bytes of each piece; one that cannot be let through at once is refused, since a piece cannot wait for a person. The receiver checks form, ranges and unknown fields. A piece that a checker or the receiver refuses ends the output, with its position.
- The core refuses a piece that leaves a gap, goes beyond what the device takes or comes after the last, and tells the brain where the next one has to begin. The output stays open.
- The core reads where a piece begins and ends and whether it is the last, never what it holds.
- The host is told that an output opened and how it ended. The pieces are no events of the body.

### Queues and limits

- A held action leaves the queue and is answered `held`. Later actions go on unless they name it as `after`.
- `after` names the first action's repeat key. The waiting action goes on only when the first ended `done`, under whatever key a new action for it has; that new action names the approval. In every other case (refused, voided, failed, cancelled, expired, `gone`, `uncertain`) the waiting action ends `cancelled`.
- A brain has a limit of waiting asks, 16 unless the spec says otherwise. More are refused as `busy`.
- The core never blocks on a write. Actions in flight are limited for each brain and device, and room for their results is kept.
- A plugin must always go on reading, and one that does not is ended.
- Events are kept for a stated size and time. A cursor older than that is answered `expired`, with the present state. So is one that comes to an event that was left out, or that may have been: a core that is killed has committed what it did last and may not have kept its event, so the next one skips a number.

### Who looks at an action

1. **The core, for every action**: is the run id its own, is the number alive, is the device name in the content that number's device, does this brain hold the device (unless the kind marks the action as [needing no hold](devices.md#kinds)), is the epoch current, has it expired in the queue. This is part of finding the way: the core reads the device name and the action type, never the arguments.
2. **A checker, only on routes that have one.**
3. **The receiver, for every action**: form, ranges, expiry, that an action type which needs an observation names one, and that one that is named is of the present generation, which a resize, a wake or a person's touch raises. An older one is refused as stale, and any action while a person has the device as taken, each with a reason of its own. The SDK does this for a connection that says when the generation goes up and when a person comes. Where the device supports it, it looks itself that the target region has not changed since. An unknown field in an action is refused.

### Routes and checkers

The body's spec says which connection's devices go to which brain, by its name or by its [seat](plugins.md#seats), and which checkers stand between, in order. Most routes have none: a click in a [contained](#lasting-actions) computer goes straight through.

- **No way around.** A plugin's box holds only [what the launcher put there](boxes.md#what-a-plugins-box-holds). It has no network and no path to another plugin. A brain names only a device; the core sends the action to the checker first. A checker sees the exact bytes of the content and answers with a verdict: allow, deny or ask. It cannot change them, and the core forwards the content it held. Only the host above the body changes routes, never a brain or a plugin.
- **A checker covers a unit, unless the spec names single devices.** One computer has many hands: a rule on its pointer alone is passed by typing a command. What must hold whatever the hand is belongs at the box's [door](boxes.md), whose gateway gives no write token without a yes. A phone or a robot has no door.
- **No answer in time, or a dead checker, is a refusal.** Several run at once where the spec allows, and `deny` wins over `ask`, which wins over `allow`. The time is 2 s, and no longer than the action may start.
- **An action that waits for a verdict is in the core's memory and nowhere else.** When every checker allows it, the core looks at it once more, writes the intent and sends it. So a core that dies has not sent it, and a halt or a new epoch that came meanwhile counts. Actions of one device keep their order.
- **The brain is told which of two it is**: denied, with the checker's words, so that it does not send the same again; or that there was no verdict, so that it tries again. While a checker is not there, the devices it stands before are not reachable.
- **Each check is whole in itself**, that of a piece too: a checker that was started anew judges the next piece of an output without having seen it open.
- **A checker refuses what it does not know**: an unknown field in an action, or a [version](devices.md#kinds) of the kind that it does not know.

Two checkers ship with Adam: **rules** (allow, deny or ask by device, action type, argument pattern and taint, compiled at start) and **approval** (asks a person).

### Lasting actions

- An action is **lasting** when it cannot be taken back.
- The [kind](devices.md#kinds) says for each action type: `always` (pay, move an arm), `never` (look at a screen), or `unless contained` (a command, a file written, a click).
- The body's spec says whether a unit is `contained`: made for this agent, so that what happens inside stays inside. Without that word a unit is not contained.
- `contained` is given together with the [identity](devices.md#registration) of the unit, which the host knows because it made the computer. A unit with another identity, or none, is not contained.
- A connection may declare more actions lasting than its kind, never fewer. It cannot declare itself contained: only the host that made the computer knows.
- **No device gets the approval checker by itself**, not even one with lasting actions. It stands on a device or a route only where the body's spec puts it there.
- Turning it on takes one line in the spec, for a device or a route, or one option of Adam's command line.
- **Without it, a brain's lasting action goes straight through**, on a person's own PC and on a robot arm too. What remains is the folder limits of the [PC sandbox](computers.md#the-pcs-own-sandbox) where the brain works through it, the [limits a device declares](devices.md#limits-a-device-declares), [halt](#stop) and the [journal](#what-stays-in-the-core-on-every-route).
- With it, an action whose effect nobody can tell, such as a click on a web page's "pay" button inside a contained computer, is still not asked about, and the documents for users have to say so.

### Asking a person

- On `ask` the core stores the held action in its journal with a lifetime of its own (days, not the action's seconds), tells the host, and the held action survives sleep and restart.
- The person is shown a text and a picture made from the content and the kind. The brain's own words may stand beside them, marked as the brain's.
- An approval works once. It names the stored action and the brain that sent it. `hand over` ends it.
- An approval, of an action or of a hold, is bound to the thing behind the device: a connection registers its unit with an [identity](devices.md#registration). The approval is void when the device comes back with another identity, or gives none.
- After a yes, an action that needs no observation runs as stored, in a new envelope.
- An action that needs an observation, or carries one, never runs as stored. The brain sends a new action with the approval, and the approval checker compares it with the approved one: device identity, type and arguments. Only the observation and the position may differ. The kind's rule must also show the same target: the region of the picture, the element, or the focus for keys. It must do so even when position and arguments are equal. Any other difference, or a target it cannot show to be the same, asks again.
- `halt` voids every waiting `ask` and every approval not yet used. After `resume` the brain asks again.

### Approval of a hold

- A person can approve that a brain *holds* a device, for a stated time and within stated ranges or patterns. Inside that no question is asked, and outside it each action asks again.
- During a hold the approval checker stays on the route and compares each action with what was approved, and the device's own limits hold beside it.
- The core ends a hold and tells the route's checkers, as it tells the brain. `halt`, `hand over`, a person's touch or the end of the time ends it.

### What stays in the core on every route

- **The taint mark** says that a brain has read something untrusted. It is a hint for rules, not a wall. The core delivered everything a brain has read, so it stamps the mark on each action; what to do about it is the checker's.
- New trusted input does not clear the mark. Only a brain started without its old state does. The mark goes along into memory entries, the state blob and proposals.
- A brain with a door to anything but a model that brings in no outside content is always marked.
- **The journal of actions.** The intent of an action is on the disk before the action leaves the core, unless its kind marks the action type as [safe to repeat](devices.md#kinds). Whether the unit is contained does not matter here: a command that runs twice does harm in a contained computer too.
- A [lasting](#lasting-actions) action always has its own intent, inside a hold too. An [output that flows](#an-output-that-flows) has one, and its pieces have none.
- So a crash leaves a record of all that may have happened. This is about recovery, and is needed where nobody checks.
- Reads and pointer moves are safe to repeat and are not journalled one by one.

### Inputs and the brain's state

- An input is accepted only when it is on the disk, and is kept until the brain's state holds it.
- A host's `cancel` of what a brain is working on, and a `halt`, are inputs of the brain too, in the same order as the others. So a brain that dies before it wrote one down gets it again.
- The state is a snapshot and the records after it. The core answers a write of it only when it is on the disk.
- **The core never reads what a record says. The envelope of the write tells it what it has to know**: the number of the record, the numbers of the inputs in it, and the repeat keys it settles: those whose end is in it, and those the brain gives up without sending. The core stores the record and drops those inputs and keys in one write to the disk, so no crash falls between the two.
- Record numbers go on after a snapshot and after a restart, and none is given twice, because repeat keys are made from them. A write that comes again with the same number and the same content is one record; with other content it is refused.
- A snapshot names the last record it stands for. When the snapshot is on the disk, the core deletes the records up to that one and the snapshot before it.
- A brain's `say` has a repeat key too. It ends `done` when it is on the disk; a host reads it by its cursor, so a `say` that is sent again under the same key is one text, for as long as the key is not settled.

### Forgetting a conversation

The conversation of a brain is its state, its inputs, its actions, the events that hold what was said and done, and what connections keep of its actions. A host has it deleted as a whole. **One write begins it, and a core that dies later does the rest before it starts anything.**

| | What becomes of it |
|---|---|
| State, inputs and actions of the brain | deleted in the first write, which also gives the brain a new key prefix |
| The brain | started again. It starts as one that never ran, and its input numbers go on |
| Kept events | emptied in their place. The number, the source and the time stay, so a cursor stays good, and `ModelUsed` stays whole |
| The two files of the core | written anew, so that no free page holds an old text |
| What a connection keeps, and what still runs | the core names the old key prefix to each unit that the brain's actions went to. The connection ends what runs under it at once and deletes its outputs and notes |
| A unit that is away | the core keeps the prefix on its disk and names it each time the unit is reached, until the unit has answered |
| Files in a computer, the spec, conversations of other brains | stay |

- The call answers when no unit is left, or after 10 s, and names those that are. It does not wait for a unit that is away.
- **The key of the call is kept for good.** The same call later says which units are left then, and deletes nothing that came after it.
- The key of a forgotten input is kept as long as any, without its content. So an input that is sent again late is not taken for a new one.
- What ran and has not been confirmed to have ended stays among what a halt names.

### Open actions after a loss

**An action is open while one of its sendings is alive**: the core has decided to send it, and has heard neither an end of it nor "not started". `idle`, the open actions in the status and the limit on open actions of a device all use the word in this sense. The core numbers each sending of an action, and the number is in the intent and the envelope: 1, and one more each time the action is sent again under its key.

- **The core asks before it gives up.** When a connection registers, after its own restart or the core's, the core sends it the repeat keys and sending numbers of its unit's open actions. The connection answers for each:

| Answer | What the core does |
|---|---|
| ended, with the end | writes the end |
| running | the action stays open, and its output goes on from where the core stopped |
| not started | closes this sending, so the action is not open any more. The brain may send it again under the same key, with the next number, or give it up and settle the key |
| unknown | writes `uncertain` |

- **"Not started" is a promise, not a look.** Before a connection says it, it makes sure that this sending can never start later, also when the message is still on its way or the program that starts it is slow. Where it cannot make sure, the answer is "unknown".
- The core notes on the disk when it first hears that a sending runs, or gets output of it. If the connection says "not started" of such a one, the thing has lost its memory, and the core writes `uncertain`.
- **A connection may find out by itself that a sending did not start**, without being asked, when what was to start it died or gave no answer. It reports "not started" with the same promise, and the core does the same: it closes the sending, and the brain may send the action again. It does not report `failed`, after which the brain would not send it again.
- While the core asks, it sends the unit no new action but `cancel` and `halt`.
- The core also writes `uncertain` when no answer comes within 30 s of the registration, when the unit has been away or out of reach for 15 minutes or the time the spec gives, when the unit comes back with another [identity](devices.md#registration), or with none where it had one, and at once when the kind says that its ends cannot be looked up.
- **`uncertain` for want of an answer is asked about once more.** When it was written because time ran out, the command may still run. The core keeps such a key and asks again when the unit registers. The brain gets the answer as an input: ended, with the end; running, and later its end; or not started. The end that was written stays `uncertain`. An answer that comes by itself after the 30 s is taken for this one. The key is dropped when the end is known, when the answer is "not started" or "unknown", or when the unit comes back with another identity.
- A connection says when it does not reach a unit. When the time is over, the core takes the unit out, and the connection registers it again when it reaches it. So the asking comes before any new action.
- **A brain asks the core for an end by its repeat key.** The answer is the end, still running, not started, or not known yet while the core itself still asks. "Not started" means that no intent is on the disk or that the connection said so. For an action type that is safe to repeat it may be said of one that did run.
- The core keeps an end until the brain's state holds it. Then the key is settled: the core tells the connection, which may forget the key, and tells it again each time the unit is reached again, by a registration or after a short cut, until the connection has answered. A key that is to be [asked about once more](#open-actions-after-a-loss) is told only after that. **A brain never asks for a settled key and never sends under one**, since the core no longer knows it and would say "not started". A record that settles the key of an action that is still open is refused. The key of one that was closed as "not started" is not open, so a brain that was cancelled before the action started can give it up.

### Stop

- **Cancel** stops one action. It may be refused or come too late.
- **A stop holds until it is carried out, and it is the core that sees to it.** A cancel of an open action is on the core's disk before it is sent, but for the [cut-off of an output](#an-output-that-flows), and a halt is written with every action that may still run. These are the open ones, and those that ended `uncertain` for want of an answer, which the core still has to [ask about](#open-actions-after-a-loss) or of which it has heard since that they run, their keys settled or not. So a halt during a long cut also stops a command that was called `uncertain` before the halt. The core sends the stop again each time the connection says of such an action that it runs, and each time the unit is reached again, until it has the end. So a stop outlives the death of the core, of the connection and of the link, a `resume`, and an end that is `uncertain` for want of an answer. When the answer is "not started", the action ends `cancelled`, if it has no end yet. The brain sends a cancel again after its own start or the core's, when an action of the stopped work still runs: it may have died before it sent the first. Sending it twice does no harm.
- **Halt** stops the body: queues are emptied, every device goes neutral (keys and buttons up, command groups signalled, motors as their driver defines), and it stays halted until `resume`. The core halts at once, then writes the state to the disk, and answers the caller only after that. A core that starts and finds it stays halted, and a caller without an answer halts again. The state of the halt names each action that is not confirmed to have stopped: what a plugin named in its answer, and what may still run on a unit that no plugin has given word of.
- **Halts are numbered**, and the number goes on after a restart. A `resume` names the halt it ends. It ends that one and those before, and is refused when a newer one is in force. So a `resume` that is sent again never ends a halt that came after it.
- **The brain hears of the stop before it could send past it**: its input about the halt comes before the new epochs of its devices and before the word that the halt is over. A brain that starts gets its devices first, and sends nothing until all inputs kept for it have come.
- A plugin that does not answer a halt within 3 s hangs. The core has it ended at once and started again, and stops what still runs as above. A connection answers within that time, and names the actions it could not confirm to have stopped, also those of a unit that is out of reach. The core does not count these as stopped, and the status names them until their ends come. It stops what runs on such a unit when the unit is back. The caller of the halt does not wait for any of that.
- `cancel` and `halt` work on a full disk: the core has set room aside for them.
- **Watchdog in the device**: a lease that is not renewed makes the device neutral by itself. It works with brain, core and network dead.
- A software stop is not a safety-rated emergency stop. A machine that can hurt someone needs its own.

A person at the computer [takes precedence](computers.md#a-person-at-the-computer).

## Rationale

- [ADR 0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md): halt has a socket of its own and actions carry an epoch.
- [ADR 0004](adr/0004-events-are-delivered-by-class-and-time-comes-from-the-body.md): delivery classes, the body's clock, sequence numbers, no recorder.
- An `uncertain` action is not repeated, because a send or a payment could happen twice.
- [ADR 0018](adr/0018-an-action-that-is-not-safe-to-repeat-is-written-down-before-it-is-sent.md): which actions have an intent, what the envelope of a record says, and why the core asks before it writes `uncertain`.
- [ADR 0021](adr/0021-an-output-that-flows-is-one-action-that-takes-pieces.md): an output that flows, its limit, its cut-off and its position.
- [ADR 0005](adr/0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md): content and envelope, routes, checkers, approval, and what stays in the core.
- [ADR 0027](adr/0027-the-core-keeps-an-action-in-memory-until-its-checkers-have-answered-and-each-check-is-whole-in-itself.md): where an action is while a checker looks at it, what the brain hears, and what a check holds.
- [ADR 0013](adr/0013-no-approval-stands-by-default-also-for-lasting-actions.md): no approval stands by default.
- [ADR 0003](adr/0003-one-brain-holds-a-device.md): holding, and the heartbeat of a connection.
- [ADR 0006](adr/0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md): the run id.

## Open questions

- What recording costs on an idle machine has not been [measured](evidence/fast-path.md#6-recording-every-event).
