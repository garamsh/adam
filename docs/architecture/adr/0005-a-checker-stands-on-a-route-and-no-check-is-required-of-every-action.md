# ADR 0005: A checker stands on a route, and no check is required of every action

> Status: accepted; the default of the approval checker, with the rejected options, consequences and sign that rest on it, is superseded by [ADR 0013](0013-no-approval-stands-by-default-also-for-lasting-actions.md); what a plugin's box holds is amended for the key of a model API by [ADR 0015](0015-a-brain-that-calls-a-model-api-holds-its-key.md); which actions have an intent in the journal is widened by [ADR 0018](0018-an-action-that-is-not-safe-to-repeat-is-written-down-before-it-is-sent.md)
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Until 2026-12-22 the design had one check in the core that every action passed. Most actions happen in a computer that can be thrown away, and for that check the core had to know rules, people and the meaning of actions. Some actions cannot be taken back: pay, send, delete, move an arm. The owner decided on 2026-12-22.

### Options rejected

| Option | Why not |
|---|---|
| A check that every action passes in the core | most actions happen in a computer that can be thrown away, and the core had to know rules, people and the meaning of actions. Form and freshness are better known by the receiver, rules by a checker on the few routes that need one |
| Brain and checkers inside the computer | what runs in the computer could change them, and the computer would have to be awake to think. Anthropic split the two and reports a much shorter first answer ([its post of 2026-04-08](https://www.anthropic.com/engineering/managed-agents); not reproduced here) |
| No checker unless the body's spec names one | an action that cannot be taken back would run unasked because nobody thought of it |
| Each device alone declaring what is lasting | a connection is a plugin: it cannot know whether a computer was made for one task, and one that declares too little would remove the default |
| Any other checker in the spec replacing the approval checker | naming a rules checker that allows everything would remove it unnoticed |
| An approval bound to the device's name alone | a stored action could run on another thing registered under that name later |
| Approving an action with its number and epoch in it | both change while a person thinks, so the approval would name an action that can no longer be sent |
| Running a stored click after a yes | the screen it was decided from is gone |
| Showing a person only the brain's description | a brain that was talked into something describes it as harmless |
| A taint mark that new trusted input clears | what the brain read stays in its state |
| A connection saying which of its streams are trusted | a connection is a plugin and could trust what it brings in |
| One intent for all the lasting actions of a hold | after a crash nobody could tell which of them happened |
| Asking a person for each action of a fast or constant stream | fifty motor commands a second, or every command on a person's own PC, would make the device and the asking useless |

## Decision

The body's spec says which checkers stand on which route, and most routes have none. The core looks at every action only to find its way, and the receiver checks every action's form and freshness. A checker is on by default for lasting actions.

**Content and envelope.** An action's content is the device name, type, arguments and the observation it was decided from. It is what a checker sees and what is approved, and it never changes. The envelope is the run id, number, epoch, validity and repeat key, and the core writes a new one when it releases an approved action.

**Checkers on a route.**

- A plugin's box holds only the core's sockets, at most one gateway socket, the local endpoints its spec names and, for the PC sandbox connection alone, the launcher's socket, a brain names only a device, and the core sends the action to the checker first. A checker sees the exact bytes of the content and answers allow, deny or ask. It cannot change them, and the core forwards the content it held. Only the host above the body changes routes. The launcher opens only boxes and files that the spec names, or a captured sandbox connection could open a box of its own choosing. That plugins have no path to each other is claimed for a PC only until the cluster's tests pass.
- The core reads the device name and the action type of the content, never the arguments, and refuses an action whose name is not its number's device. Otherwise a brain could name a harmless device for the checker to judge and give the number of another for the core to deliver to.
- A checker covers a unit, unless the spec names single devices, because a rule on a computer's pointer alone is passed by typing a command.
- No answer in time, or a dead checker, is a refusal. Several checkers run at once where the spec allows, and deny wins over ask, which wins over allow.
- The kind says for each action type whether it is lasting: always, never, or unless contained. The body's spec says which units are `contained`, together with each unit's identity, which the host knows because it made the computer. Without that word, or with another identity or none, a unit is not contained. A connection may declare more actions lasting, never fewer, and cannot declare itself contained.
- A device with lasting actions gets the approval checker. Other checkers do not remove it; only the spec can, by saying so for that device.

**Approval.** A held action is stored in the journal with a lifetime of days and survives sleep and restart. An approval works once, names the action and the brain, and is bound to the identity of the thing behind the device; `hand over` ends it, and so does the device coming back with another identity or none. `halt` voids every waiting ask and unused approval. The person is shown text and picture made from the content and the kind, and the brain's own words only beside them, marked as the brain's. An action that needs no observation runs as stored. One that needs an observation, or carries one, never does: the brain sends a new action with the approval, and the approval checker compares device identity, type and arguments. Only the observation and the position may differ, since otherwise other text could pass under one approval. The kind's rule must also show the same target, the region of the picture, the element or the focus for keys, even when position and arguments are equal: while the person thought, a page could have put another button at that position or moved the focus to another field. Any other difference, or a target that cannot be shown to be the same, asks again. A person can also approve that a brain holds a device for a stated time within stated ranges or patterns. The approval checker stays on the route and compares each action, and the device's own limits hold beside it. The core ends a hold and tells the route's checkers.

The PC sandbox registers an identity that the launcher makes when it makes the folder. A person's own folder has none, so it is never contained.

Identity is a connection's own word. It protects against a swap, not against a hostile connection.

**What stays in the core, on every route.** The taint mark, which says that a brain has read something untrusted, because only the core delivered what it read. It is a hint for rules, not a wall. The body's spec says for each stream whether it is trusted; without a word it is not. New trusted input does not clear the mark, only a brain started without its old state does, and the mark goes into memory entries, the state blob and proposals. A brain with a door to anything but a model that brings in no outside content is always marked. The journal of lasting actions: each has its own intent, inside a hold too, and only a continuous stream has one for the hold.

## Consequences

- A click in a contained computer goes straight to it.
- A mark that only a new brain clears will be set on most long-running brains, so a rule that refuses whatever is marked refuses most things.
- Outside contained units every lasting action waits about 4 ms for its intent.
- A new action whose arguments the brain words differently asks the person again.
- A route with a checker adds one plugin in and out, about the same again as the core loop (expected, not measured).
- A click whose effect nobody can tell, such as a "pay" button on a web page, is not caught by the default. The documents for users have to say so.
- What must hold whatever the hand is belongs at the door of a [box](0012-sluice-is-the-door-of-each-box-we-close.md), whose gateway gives no write token without a yes. A phone or a robot has no door.
- A unit that the spec does not call contained is asked about for every command, file written and click, unless a hold covers it.
- The default rests on the kind and on the spec: a kind that says too little, or a unit wrongly called contained, is not asked about.

## Signs the decision was wrong

- Harm comes from actions on routes with no checker, which a check on every action would have stopped.
- People turn the default approval off because it asks too often.
- A rule has to change an action's content, not only allow or refuse it.
