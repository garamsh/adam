# The Link contract

Governs what two sides say to each other when one has devices and the other uses them, over any way and at any size.

Built are the messages, in `contract/proto/adam/link/` and `contract/proto/adam/kind/v1beta2/`, and their types, in `contract/link` for Rust without `std` and in `sdk/go/contract` for Go. The words for checks are not among them yet. The new versions of the common kinds and their packages are in `contract/kinds` (`adam-kinds`), which `cargo deny` keeps the core from depending on. `core/decide` has the side of the core ([sizes.md](sizes.md#the-core)). The Rust SDK (`sdk/rust`) speaks it over `Link::words`, for a part that gives devices and for one that uses them, but not yet for one that does both; it does not yet say `under`. `parts/host` (`adam-host`) gives with it the one device of the kind `text`, by which a brain says a text to whoever is at the host. The PC sandbox (`parts/sandbox`), the connection to a tool server (`parts/tools`) and the connection to a MICA computer (`parts/mica`) are parts that give devices, and the text brain (`parts/brain-llm`) is one that uses them; no other part speaks the contract yet. The core program that speaks it is `core/linux` (`adam-core-linux`). The packages start it: [the guide](../guide/run.md) runs a body on it. The pull request that builds a part of this moves the sentences about that part.

## Current decisions

### What a part says of itself

- A **part** is whatever speaks to the core. It says what it **gives**, its devices (`Register`), and what it **uses**, kinds of device that it reads or holds (`Hello.uses`). There is no role.

| Usually called | Gives | Uses |
|---|---|---|
| motor, speaker, screen, commands | yes | |
| a brain | | yes |
| a model that finds things in pictures | places | a camera |
| a model that moves | a hand that can be asked | places, an arm |
| a control part that holds sensors and motors together | an arm | |
| a checker | | judges actions, by an addition |

- A part that does both has one link. Who sends a word says for which side it is meant. When the link ends, what it gave is away and what it held is released.
- **The spec joins uses to parts.** Where one part alone uses something, it gets all there is and the spec says nothing. Where several do, each names under `uses` the part behind its own word for a thing, and the core calls the unit by that word towards it. Nothing in the spec changes, joins or filters a value: that is a part's work.
- What does not fit ends with a `Bye` at the start that names both kinds. So does a circle of parts that act on each other. A circle in which they only read each other is allowed.
- **A part that the Linux core starts says `Hello` within 10 s**, of being started and of the end of a session, or it is ended and started again. One that takes long to get ready says `Hello` first and registers its devices after.

### Words

Twelve words are the base, and every part speaks them.

| Word | From | Says |
|---|---|---|
| `Hello`, `Bye` | both | who I am and what I can take; the session is over, and why |
| `Register`, `Registered` | device side, using side | this is so now; taken, or why not |
| `Event` | device side | what a device saw |
| `Act` | using side | do this |
| `Report` | device side | it runs, it ended so, or it never started |
| `Settle` | using side | the end is safe, forget it |
| `Ask` | using side | what became of this |
| `Stop`, `Stopped` | using side, device side | stop one, all, or let go; it is done, except these |
| `Alive` | both | I work, and the core's time |

The rest are additions. A side sends one only when the other named it.

| Addition | For |
|---|---|
| flow | pieces that an action takes or gives: sound, joints, files, the output of a command |
| memory | a brain whose state and inputs the core keeps |
| erase | a thing that keeps something of an action on a disk |
| pools | large pictures in shared memory on one machine |
| checks | a part that judges actions |
| packages | a device whose kind the core does not know |
| use | a part that says what a call of a model used |

### An action

- **`NotStarted` is a promise** that nothing happened and nothing will under this sending. The same may be sent again. An end is the end of something that had begun: done, failed, stopped, or nobody can tell.
- The name of an action is a random number that the core made with the empty state of its sender, and a number that the sender counts up. It is less than 2^63, and an `Act` with a higher one ends the session.
- An action that is not safe to repeat is on the core's disk before it is sent, as [today](core.md#what-stays-in-the-core-on-every-route).
- **`under` names the action that this one serves.** When that one ends or is stopped, the core stops this one. An approval of that one counts for this one. It gives no right.
- **A key stands for one content.** An `Act` with a key that was used for another device, type or arguments is answered `NotStarted` with `KEY_USED`, and nothing is said of the action that has the key. So what never started is sent again under its key only with the same three, and changed under a new number. What was refused because there was no such device can go under its key to one that is there. The core compares a SHA-256 of the three. It has one as long as the action is open, its end is kept, or it may be sent again. Later, and for a part that does not remember as soon as the action is over, it answers as to an `Ask` and starts nothing. A number of which nothing was on the disk when the core started is not known to it, and `Ready.next_action` is beyond it.
- **What a device does by itself while it is attached is an action too.** Then a stop ends it, and it does not begin again before it is asked.
- **What stands behind a part counts for the part.** An action on a part that holds something lasting, or something of which the core does not know that, is on the disk before it is sent. An event of a part that reads anything that may not hold an instruction may not hold one either, for as long as the core runs.
- **`seen_us` says when that was so from which the action was decided.** An event made from others carries the time of the oldest. A device refuses an action decided before its last change, and leaves out a piece that is older than its kind allows.

### Who holds a device

- Every user sees the events. One holds the device and acts on it. Two that want to hold one are refused at the start.
- A holder has no lease of its own. It loses the device when its link is silent for the time it gave, when it lets go, or when the spec names another.
- **One part has no wall inside.** A model that reads what strangers wrote and holds an arm near people is made as two parts, or the arm keeps to limits of its own.
- When a holder loses the device, its epoch goes up and it is told to let go. It is away for everyone until it answers, and a device side that does not answer within 3 s is cut off. What the holder before sent comes too late and is dropped.

### Pieces and pools

- Each sender keeps a piece until `Reached` says that it was applied. After a loss it goes on from there: the core with what it holds, and a device side from `Ask.from`.
- `Hello.room` says how many bytes of pieces a side holds, over all its actions, and each piece counts for its data and 16 bytes. So a slow reader slows its own action and no other.
- Of an action whose kind says that only the newest piece counts, one that waits gives way to a newer one.
- **In a pool each reader has one slot of a stream at a time.** Meanwhile only the newest event waits for it. `SlotFree` tells the writer that nobody has the slot any more and that it is not the newest. A writer that has two slots more than readers always finds one that is free.

### Before a unit is registered

- A unit lasts as long as the spec names its part. When it does not, the way of the part is closed, its units are taken out, and what of an action on them is not known ends as not known. What the part remembers stays.
- Where the spec says so of a part, the core asks who runs it before it registers a unit of that part. Until the answer the unit is there for nobody. Without one in 10 s it is refused.
- It is asked in each session anew. A unit does not change where it acts (`Unit.reach`) within a session.
- **The wider of what the spec and the unit say counts** as where it acts, and a unit that says nothing counts as the widest. So neither makes it narrower than the other says.

### A part that remembers

- The core keeps the state of a part that the spec calls one that remembers, and what the host says to it. It never reads the state. What is kept for how long is in `core/decide/src/memory.rs`.
- The core tells it, in this order: `Hello`, its state (`Recall`), the devices, what it has not taken in (`Input`), and `Ready`.
- **Nothing said is lost or comes twice.** An input counts once it is on the disk, also while the part is not there. It is told until a `Keep` names it, and the record and that the input is done are one write. What comes again under the same key is one input.
- **What a brain says to the owner is an action `say`** on a device of the part that the spec names under `host.from`. When it ends done, the host reads its text as `Said`, once for its key; one that did not start, failed or was stopped is not said. One of which nobody can tell is read when it turns out done. The action goes out only once its text is on the disk. Only the code of the Body contract reads the text.
- The writes of a state go to the disk one after the other. When one is refused, so are all behind it, and the part gives them again.
- **A state has a limit**, in bytes and in records after its snapshot. A record for which there is no room is refused, and the part writes a snapshot before it gives that record again. All that answers a `Hello` fits at once on the way, so a part that remembers takes words of 8 KiB at least.
- **No action is started twice.** The numbers that a part has used count beyond its session and beyond a start of the core. To a used one the core answers as to an `Ask`, unless the action never started. `Ready.next_action` says where a part goes on that does not remember its last number. It counts the actions that left no record too: one whose number is more than 1,024 beyond the last on the disk goes to the disk as well, and after a start of the core the number is beyond that distance.
- **No end is lost.** The core keeps the end of each action until a `Keep` of its sender settles it, also over its own death, and says it to who asks. What ended while the part was away it asks for when it is back.
- When the session of such a part ends, its actions stop, but for those of which the thing keeps something (`ActionRule.keeps`) and that take no pieces. Those go on, and the part hears of them again when it is back. What they gave meanwhile is not told again, since the thing keeps it.
- What is found out late of an action of which nobody could tell is an `Input`: that it runs, and how it ended.

### What a model used

- A part that calls a model says what each call used (`Used`), in the form of the Body contract and under a name that no other call gets. The core does not read it, and the host gets it as the event `ModelUsed`.
- **A call is counted once.** The host counts by the name, so an event that it reads twice adds nothing.
- It is said before the answer that the call brought is kept, and the core writes the two in that order. So a use is missing only where the answer was lost with the core and the call is made again. A call that failed or was given up is told as far as the provider had counted it.
- It holds no text and stays when the conversation is forgotten. While the disk is full it waits, and the other events that wait make room for it first.

### Forgetting

- The core forgets all that it keeps for a part in one write: its state, what was said to it and the ends of its actions. The part begins anew with another `Key.origin`. The numbers of its inputs go on, and the key of each stays known.
- What still runs of it is stopped. Every unit that an action of it went to is told `Erase`, when the forgetting is on the disk, and again every 30 s and after each `Registered` until it answers `Erased`. A unit that is away stays named until it is back.
- A unit that does not know the addition keeps nothing of an action that is settled, so it is done when nothing of the part runs there. So is one that comes back without the memory of its actions.
- **The body is idle** when no action is open, nothing waits for the disk, and every part that remembers is there, has taken in everything and has said in `Doing` that it has no task.

### Waiting

- Everything the core waits for has an end, except what a device side says to be running, a write that must not be lost, a unit that has to erase something, and a slot that its reader keeps. The times are in one place, `core/decide/src/waits.rs`.

### Loss and return

- Either side is lost when nothing was heard of it for the time it named. Every word counts. `Alive` comes from the loop that does the work, and never from a timer beside it. In a part that holds a device it is the loop that sends values to that device.
- On a loss the device side makes its devices safe by itself.
- A device that can move by itself sets `must_rearm`, and keeps to it also when its line was pulled and it is alone.
- A thing names its memory of past actions by a **mark** that the core made, and keeps the mark exactly as long as the memory.

| The thing says | The core | The thing |
|---|---|---|
| a mark the core knows | asks for each open action and sends nothing new until all are answered | answers |
| none | gives a new one and asks nothing | takes it |
| a mark the core does not know | the same | makes itself safe, ends what runs, drops that memory, and then takes the new mark |

- `READY` without a memory is a promise that nothing from before goes on. Then actions that the kind ends with their device are "stopped", and under an `AWAY` nobody can tell.

### Ways

The contract asks a way for bytes in order, for knowing who is at the other end, and for three lanes: urgent (`Stop` and `Stopped`, before everything), sure, and loose (what is better lost than late; one place for each action and stream).

| Way | Urgent lane | Who is there | Large data |
|---|---|---|---|
| one program | a queue that is read first | the program itself | passed on |
| Unix socket | a second socket | the kernel says | shared memory |
| serial, USB | frames | who holds the cable | none |
| network | a second connection | certificates on both sides | in pieces |

- The contract makes no encryption of its own. A chip that cannot hold a certificate stands behind a machine that can.
- A stop waits at most for the word that is being sent. So a slow way takes small words: 256 bytes are about 23 ms at 115,200 bits a second.
- A side names the largest word that it takes in its `Hello`, and before that a word to the core is at most 4 KiB and one to a part 256 bytes. What the core says to every part fits in 256 bytes, and a list that does not fit goes in several words.

### How a part is started

Of this section, the message `Start` is defined, the core and the launcher hand it over and the Rust SDK reads it.

- A part that runs as a process of its own inherits four descriptors: **3** the socket of ordinary words, **4** the socket of urgent words (`Stop`, `Stopped`), **5** a file with one `Start` (`adam/start/v1alpha1/start.proto`), **6** a file with the key of a model's API, empty for a part without one. No environment variable says any of it. A part that misses one does not start, and passes none of them on.
- `Start` carries the part's name, its settings, its endpoints, the names, hosts and placeholders of its secrets, and whether the internet is limited. It has no field for a role: what a brain is told is in its settings, which it reads in its own shape and of which it refuses a name it does not know. The kinds a part may use are the core's alone.
- A part reads `Start` before any version is agreed. So `Start` only gains fields, no field of it changes what it means, and a part ignores a field that it does not know.
- **A part says its `Hello` within 10 s** after it was started, and again within 10 s after a session has ended. Until then the core takes it for one that runs, and after that for one that does not.

### Frames

- On a way that loses nothing: four bytes of length, the large end first, and one word.
- On one that does: COBS over a head, the session, what was received, one word and a CRC-32, and a zero byte. The head has the version of the frame in its upper two bits in every version, the lane, and a number of four bits. Up to 7 frames of a lane are on their way.
- A frame of a version that is not known is dropped without an answer and counted, and the count is in the body's status.
- Several chips that speak this contract on one line are not carried. Several motors that speak their maker's are: the part that holds the line registers each.

### Time

- `_us` is microseconds since the core's run began. The part learns it from `Hello` and `Alive`, anew in each session.
- It is never written to a disk. What is kept has `_unix_ns`, and its order is its number.

### Versions

- The first `Hello` names the versions that a side speaks, and the core picks one. A new field, word or value needs no new version.
- What is not known is ignored, and an enum value that is not known counts as zero, the careful one. Two things are never ignored: a field in the arguments or pieces of an action, which is then not started or ended, and the form of a `Stop`, which is then a halt.
- **A field that delays or forbids the start of an action is added as an addition**, and the core sends such an action only to who named it, since an older receiver would pass over the field and start.

### Shapes

Whatever a device is, what goes back and forth has one of these shapes. Who makes a new kind picks from them, and the core looks at the shape and never at the kind.

| Shape | For | In the contract |
|---|---|---|
| do once and get the result | a command, a click, a question to a tool | `Act`, then `Report`; the key makes sure that it is not done twice |
| the last state | where a pointer is, whether a door is open | an event of a stream that is a state: who comes later gets the last one |
| something that must not be missed | a button was pressed, a limit was touched | an event of a stream of which every one counts |
| a flow, every piece | speech, a file, a planned path | pieces of an action; a slow reader slows the sender |
| a flow, only the newest | where a joint has to be now | pieces of an action; one that waits gives way to a newer one |
| a flow with gaps | the output of a command, the sound of a microphone | pieces or events that say by their position or number that something is missing |
| a large picture | a screen, a camera | an event of which the data is in a pool on one machine, and in several words elsewhere |

**The common kinds are examples written in these shapes**, such as `command`, `files` and `monitor` in `contract/kinds`. They have no place of their own in the contract: a kind that a maker writes has the same rights, and the core knows neither.

### Kinds

- A kind gives its actions and streams numbers, says how pieces are delivered, and whether an action ends with its device, needs no guard, or leaves something that its sender may come for. An action of which the kind does not say that it needs no guard needs one.
- A part registers a kind by name and a short digest. Only when the core does not know it does the part send the package.
- **A package that came over a link gives no right.** Until the spec's `kinds` holds the whole package, each of its actions counts as lasting and as not safe to repeat, and is not believed to need no guard, to need no hold or to end with its device. The short digest finds a mistake and not an attack.
- **A kind, an action, a stream, a field and a device each have a description**, for people and for an AI: at most 1,024 bytes for a kind and an action, 256 for a stream and a field, 120 for a device. What is longer is refused, and so is one with a control character, a line break or a character that changes the direction of the text.
- **A description gives no right.** It is what the maker says. No right, guard or approval follows from it, and a brain gets it as a text that is not to be trusted. The core hands it on and reads no meaning in it. A chip leaves that of its device out.
- The values of a device have at most 16 KiB, and those of all devices of a part together 1 MiB. A part whose `max_word` a device does not fit gets it without its description, and if that is not enough as away and without its values.

## Rationale

- [ADR 0031](adr/0031-the-core-knows-no-kind-and-a-part-says-only-what-it-gives-and-what-it-uses.md): gives and uses, holding, `under`.
- [ADR 0032](adr/0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md): one contract, lanes, marks, time.
- [ADR 0033](adr/0033-an-action-that-never-started-is-told-apart-and-what-moves-needs-a-guard.md): what a start and a `READY` promise.
- [The prototype](evidence/link-prototype.md): what was tried and measured.

## Open questions

- Devices of several parts that have to begin at the same moment, such as two arms. An addition "make ready" and "now" would carry it.
- Several chips on one line: the frame needs an address and rules for who speaks when.
- Bluetooth and networks were only thought through.
