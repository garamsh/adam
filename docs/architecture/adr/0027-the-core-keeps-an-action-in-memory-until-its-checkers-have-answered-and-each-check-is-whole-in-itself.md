# ADR 0027: The core keeps an action in memory until its checkers have answered, and each check is whole in itself

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0005](0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md) decides that a checker stands on a route, sees the exact bytes of an action and answers allow, deny or ask, and that no answer in time is a refusal. It leaves open what the two say to each other, where the action is meanwhile, what the brain hears, and what becomes of it when one of the three dies.

### Options rejected

| Option | Why not |
|---|---|
| The intent is written first, and the checkers are asked then | each refused action would leave a record and need an end, and the disk would be waited for before a verdict that may be "no" |
| The action that waits is written down by itself | one more write for each checked action. What it would save is nothing: the brain has the call in its state and asks for it after a restart anyway |
| The brain asks the checker, and shows its word to the core | a brain that was talked into something would hold the proof |
| A refused action ends `failed` | an end is kept until the brain's state holds it, for something that never left the core. A brain has a way for an action that was not taken already |
| Each reason of a missing verdict has a refusal of its own | a brain does the same for all of them: it waits and tries again |
| A checker is told when an output opens and then gets its pieces alone | a checker that was started anew would get pieces of an output that it knows nothing of, and would have to refuse or to guess |
| A word of its own for a check of a piece | a checker that does not know it would leave it unanswered, and its author would learn of it from a slow output. As a field of the one message it is in front of whoever writes a checker, and the suite tries it |
| The core compares the kind's version with a list in the checker's `Hello` | a checker that judges only by the device's name needs no list, and the one that reads the arguments sees the version in each check |
| The time for a verdict is a setting of the spec | nobody has a checker that needs more, and a long one holds up all that the brain does on the device |
| The checker of a route is asked one after the other | the times add up, and the answer is the same: the strictest counts |

## Decision

1. **The core holds the action in memory and sends each checker of its device a `Check`, all at once.** With every verdict `allow` it looks at the action once more as if it had just come, writes the intent where one is needed, and sends the content that it held. So a halt, a new epoch or a unit that went away while a checker thought counts.
2. **Nothing is on the disk before that.** A core that dies has not sent the action, and answers "not started" for it. A cancel drops it, with the same answer.
3. **Actions of one device keep their order.** One that is allowed waits for those before it on the same device that have no verdict yet.
4. **A verdict counts for 2 s**, and no longer than the action may start. The check says until when.
5. **The brain hears one of two refusals.** `REFUSAL_DENIED` with the checker's words: do not send the same again. `REFUSAL_AWAY` for a checker that is not there, ended or was too slow: try again. While a checker of a device is not there, the device is not `reachable`, so a brain that waits for the list of devices waits for the checker as well.
6. **`ask` is `REFUSAL_DENIED` until the core can ask a person**, and the words say that nobody can be asked.
7. **A check is whole in itself.** It has the content, the key, the brain, the unit, the kind with its exact version and the [taint mark](../core.md#what-stays-in-the-core-on-every-route). A check of a piece has the content of the action that opened the output too.
8. **A piece that does not pass ends the output**: the core cuts it off, and the end is `failed` with `END_REASON_DENIED` and the position that was applied. The same goes for a piece without a verdict in time, since what comes behind it cannot wait.
9. **A checker denies what it cannot judge**: a version of a kind, an action type or a field that it does not know. The core gives it the packages of the kinds that the spec brings.

## Consequences

- An action on a route with a checker costs one more message each way, and no write.
- A slow checker holds up the other actions of the same device, for 2 s each at the most. Other devices go on.
- A brain that does not know `REFUSAL_DENIED` takes it for a refusal without a name, which the contract has had from the start.
- A checker may keep nothing, so it can die at any moment and be started anew.
- The content of the opening action goes to the checker again with each piece. It is small in the kinds there are: a speaker's holds a format.
- An approval by a person needs more: the action has to outlive the core, so it will be written down when the verdict is `ask`.

## Signs the decision was wrong

- Brains try an action again and again that no checker will ever answer for.
- A checker needs to know what it answered before, and keeps it beside the core.
- Speech or motion stutters on a route with a checker because its pieces wait.
