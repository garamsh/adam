# ADR 0018: An action that is not safe to repeat is written down before it is sent

> Status: accepted; a thing is asked only under a mark that the core knows ([ADR 0032](0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md))
> Date: 2026-12-27

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0005](0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md) has the core write an intent for each lasting action only. A command in a contained computer is not lasting, so after a crash the core could not say whether it had been sent, and a brain that asked would have run it twice. The core also could not know what a brain's state holds, since it never reads it, and called every open action `uncertain` after a restart, although a command goes on without the core and its end can often still be found.

### Options rejected

| Option | Why not |
|---|---|
| Intents for lasting actions only | "not started" would be false for a command in a contained computer |
| An intent for every action | a read or a pointer move costs 4 ms more for nothing |
| Leaving it to each connection to refuse a repeat | not every thing behind a connection can; a tool server cannot |
| The core reads the brain's records | it would have to know every brain |
| Answering "not started" from a look at what is there | the message, or the program that starts the command, may only be slow, and the command would run after the answer |
| `uncertain` for every open action after a restart, corrected later | an action has one end, and the brain would already have acted on the wrong one |

## Decision

1. **The core writes the intent of every action to the disk before it sends it, unless the kind marks the action type as safe to repeat.** Whether the unit is contained does not matter. A lasting action has an intent in any case. This widens what ADR 0005 says under "What stays in the core, on every route"; the rest of it stands.
2. **The envelope of a write to a brain's state says which inputs the record holds and which repeat keys it settles.** The core stores the record and drops them in one write. A brain neither asks for a settled key nor sends under one. A snapshot lets the core delete the records it stands for.
3. **After a loss the core asks the connection for each open action by its repeat key**, and writes `uncertain` only when nobody can tell, or not in time. The answer "not started" is a promise that this sending can never start later. When `uncertain` was written because time ran out, the core asks once more when the unit is back and tells the brain.

## Consequences

- Every command waits about 4 ms for its intent, and so will every click and key.
- A connection has to remember what it did, by repeat key and sending number, until the core says that it may forget, and it needs a mark that only one side can make: the one that starts a command or the one that answers for it.
- A kind has to say for each action type whether it is safe to repeat and whether its end can be looked up.
- A unit's identity is needed from the first version on, since a computer made anew under an old name has not seen what the old one ran. For the same reason the identity holds a mark kept on the disk that holds the memory.

## Signs the decision was wrong

- The wait for the disk shows in how a body that works a screen feels.
- Most connections can answer only "unknown".
- A kind marks an action as safe to repeat, and a repeat does harm.
