# ADR 0021: An output that flows is one action that takes pieces

> Status: accepted; pieces also flow out of an action, and the sender counts where the core refused ([ADR 0032](0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md))
> Date: 2026-12-29

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Speech to a speaker and the targets of an arm go out bit by bit while the brain still makes them. The contracts had only actions that are whole when they are sent. Nothing named one output, so a brain could not say that no more comes, could not cut off the rest, and was not told how far a cut-off output had got. A voice model needs that position at each cut-off, to know what the person heard. A brain also makes speech faster than it is played, so without a limit the words pile up, and with the rule for a stream they are lost.

MICA has the same need at its microphone device and answers it with one long action, a limit on how far ahead sound may be sent, and the position in every end ([`microphone.proto`](https://github.com/garamsh/mica/blob/33cbaca5/lib/computerapi/proto/mica/microphone/v1alpha1/microphone.proto)).

### Options rejected

| Option | Why not |
|---|---|
| Each piece an action of its own | an end, a key and, for speech, a write to the disk for each 20 ms of sound; the pieces have no common end and no common position |
| Pieces of the class stream | the oldest are dropped when the reader is slow, so words of an answer are lost |
| The device grants room step by step | it needs a first grant before the first piece, and says no more than the position and a fixed limit do |
| No limit, and the core tells the brain to wait | the core would have to hold what the brain makes, and a cut-off would have more to throw away |
| A cut-off raises the epoch of the device | the epoch is the unit's, so it would void what the brain sent to the other devices of that unit; the key already names the one output |
| A cut-off that lets what the device has taken run out | the person who interrupts still hears it |
| An output goes on after a loss | the sound is late by the length of the loss, and an arm would go on with an old plan. Two sides would have to agree on where it goes on |
| A piece that takes back pieces sent before it | no device needs it yet; a brain that changes its plan cuts the output off and opens a new one |

## Decision

1. **An output that flows is one action that takes pieces.** The kind says of an action type that it takes pieces, what a piece holds, and the unit in which a position is counted, such as samples or targets. The action opens the output, and its repeat key names it. It is checked, written down, cancelled, halted, asked for and ended like any other. When it needs an intent, it has one, written before it opens, and its pieces have none.
2. **A piece says where it begins and where it ends**, counted from the start of the output. It begins where the one before it ended. Pieces are of the class action: in order, never dropped. The brain may send them right behind the action. The class stream is for what flows in.
3. **A device declares how far ahead it takes pieces**: how many units may be sent beyond the last position it reported. The brain waits there. The core refuses a piece beyond that limit, one that does not begin where the last one ended, and one after the last. The unit says nothing of memory, so what was sent to a connection and is not applied is bounded in bytes too, over all its outputs. The core refuses a piece beyond that, and tells the brain once there is room.
4. **The last piece says that it is the last.** The output ends `done` when all of it is applied. Until then the device's longest time without a fresh command counts from the moment it has nothing left to apply, and after the last piece it does not count.
5. **A cut-off is a cancel of the output, by its repeat key.** The core drops the pieces it still holds, and tells the connection on the halt socket, before it writes the cancel to its disk. The device drops all that it has taken and not applied. No epoch is raised. The two sockets have no order between them, so a cut-off can come before its action. A connection remembers a cut-off for a sending it does not know, and when that action comes, it does not start it and ends it `cancelled` at position 0.
6. **Every end that the receiver reports holds the position that was applied**, whatever the outcome, and so does the progress before it. For an `uncertain` end the core gives the last position it was told, when it has one.
7. **An output does not outlive what sends it.** When the brain, the core or the link is gone, an output that is not complete is cut off with its position. One whose last piece has come is played to its end. When the device passes to another brain, every output of the brain before is cut off with its position, complete or not, since two brains do not move one device. None is ever taken up again. What is left is sent as a new output.
8. **A piece passes the checks of an action.** The core looks whether the action is open and its device still held in the same epoch, the route's checkers see the exact bytes, and the receiver checks form, ranges and unknown fields. A piece that a checker or the receiver refuses ends the output, with its position.

## Consequences

- A kind has two new things to say, a device has one new limit, and an end has one new field that the core reads. The mark of a stream as continuous has no use any more and goes.
- The core knows the number of units of each piece and nothing of what it holds.
- A connection keeps for each output how much it took and how much was applied, and gives both sockets their turn, so that a cut-off does not wait behind the pieces.
- Speech pays one write to the disk for each answer, before its first sound. A brain can open the output before the first sound is made.
- The host is told that an output opened and how it ended, not its pieces.
- A cut-off can be lost when the core dies before it is on the disk. The same death cuts the output off.

## Signs the decision was wrong

- A brain corrects an arm's plan so often that opening a new output each time costs more than the move.
- A device's room changes while it runs, so that a fixed limit is too low or is passed.
- Brains need an output to go on after a loss, and rebuild that by themselves.
