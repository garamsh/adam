# ADR 0025: Forgetting a conversation begins with one write and ends when nothing of it is on a disk

> Status: accepted
> Date: 2027-01-01

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A host lets a person delete a chat. What was said in it stays in the body: in the state of the brain, which the core keeps and cannot read, in its inputs, in the kept events, in the journal, and in what a connection keeps of a command, such as its text and its output. The only way to be rid of it was to delete the whole body with its computer.

Forgetting cannot be undone, reaches places that one write cannot reach together (two databases, the disk of the launcher, a computer that may be asleep), and can be cut short at any point.

### Options rejected

| Option | Why not |
|---|---|
| The brain forgets by itself, as an input asks it to | the events, the journal and the outputs are not the brain's. Whether it is done would rest on a program that may be of another maker, and that reads what it is to delete once more |
| The host deletes the files of the body | it would have to know their layout, and the spec, the use of the model and the other brains of the body are in the same files |
| One key for each conversation, thrown away at the end | a second secret to keep on the same disk, and each connection would need it for what it keeps |
| Only what is written from then on is without the old text, and the rest goes with age | the person was told that it is deleted |
| The events of the conversation are left out, so that a reader comes to gaps | a reader that was away gets one answer `expired` for each gap between what stays, such as the use of the model, and cannot tell a gap from a loss |
| All events go | the host counts the use of the model by them, and reads those of other brains |
| The call answers only when every computer has deleted its part | a computer may sleep for weeks |
| The call answers at once, and the host reads from events when it is done | each host would have to wait for an event to keep the one promise that it gives |
| The right to `say` is enough | whoever may speak to a brain, such as a web page's visitor, could delete what others said |
| The right to configure is needed | it is the right to use [every key that the launcher holds](../body-contract.md#current-decisions), far more than a chat's delete button should have |
| The records of the brain go, and it goes on running with a message that says so | each brain would have to forget in its memory too. A process that has ended has nothing left |

## Decision

1. **`Forget` is a call of the Body contract with a right of its own.** It names a brain. The conversation is all that the core keeps for that brain.
2. **One write is the point of no return.** It deletes the brain's state, its inputs and its actions, and gives it a new key prefix. A core that dies before it has the whole conversation, and one that dies after it has none of it for use and ends the deletion before it starts anything.
3. **The brain is started again**, and starts as a brain without a state does. Its input numbers go on, since a host knows inputs by their number.
4. **The kept events of the conversation are emptied in their place.** Each keeps its number, its source and its time, and says only that it was erased. So a cursor stays good, and a reader that was away learns that there was something. What the host counts by, the use of the model, stays: it holds no text.
5. **Both files are then written anew**, so that no page that is free holds an old text.
6. **A connection deletes by the key prefix**, not by the single keys: the core let go of most of them long ago, and their outputs stay for days. It ends what runs under such a key first, without asking it to end.
7. **The answer says which units are left.** The call waits up to 10 s for the units that are reached, and the same call later says what is left then. What is left is on the core's disk and is told to a unit whenever it is reached.
8. **The call has a key, and the core keeps that key for good.** After 7 days the same call would otherwise delete the conversation that came after.
9. **The files of a computer stay**, those that the brain wrote there among them. They belong to the computer, and the person may have them open.

## Consequences

- A brain of any maker forgets without a line of code for it, since it only ever starts.
- A device that outlives the conversation, such as a person's microphone, stays attached.
- A connection of another maker has to know one more message. One that does not never answers it, and its unit is among those left.
- For the time of the deletion the core does nothing else: for a second or so with a large state.
- What a reader has read before stays with that reader. What the model's API and a tool server keep is theirs.
- Overwriting is not promised: a disk may keep an old block until it is used again. Who needs that encrypts the disk.

## Signs the decision was wrong

- Hosts keep a list of units that never come to forget, and a person asks why a deleted chat is "almost" deleted.
- Forgetting a large conversation takes so long that the core is taken for one that hangs.
- Hosts need to forget a part of a conversation, such as one message.
