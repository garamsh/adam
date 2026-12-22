# ADR 0005: A checker stands on a route, and no check is required of every action

> Status: accepted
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
| Asking a person for each action of a fast or constant stream | fifty motor commands a second, or every command on a person's own PC, would make the device and the asking useless |

## Decision

The body's spec says which checkers stand on which route, and most routes have none. The core looks at every action only to find its way, and the receiver checks every action's form and freshness. A checker is on by default for lasting actions.

**Checkers on a route.**

- A plugin's box holds only the core's sockets, at most one gateway socket and the local endpoints its spec names, a brain names only a device, and the core sends the action to the checker first. A checker sees the exact bytes and answers allow, deny or ask. It cannot change them, and the core forwards the bytes it held. Only the host above the body changes routes.
- A checker covers a unit, unless the spec names single devices, because a rule on a computer's pointer alone is passed by typing a command.
- No answer in time, or a dead checker, is a refusal. Several checkers run at once where the spec allows.
- The kind says for each action type whether it is lasting: always, never, or unless contained. The body's spec says which units are `contained`, and without that word a unit is not. A connection may declare more actions lasting, never fewer, and cannot declare itself contained.
- A device with lasting actions gets the approval checker. Other checkers do not remove it; only the spec can, by saying so for that device.

**Approval.** A held action is stored in the journal with a lifetime of days and survives sleep and restart. The approval names that action, works once and is bound to the identity of the thing behind the device: it is void when the device comes back with another, or has none to give. An action with no observation then runs as stored; one on a screen goes back to the brain to look again. A person can also approve that a brain holds a device for a stated time within stated ranges or patterns. The approval checker stays on the route and compares each action, and the device's own limits hold beside it. The core ends a hold, on `halt`, a person's touch or the end of the time, and tells the route's checkers.

**What stays in the core, on every route.** The taint mark, because the core delivered what a brain has read and so only it can say whether something untrusted came since the last trusted input. The journal of lasting actions, whose intent is written before the action leaves, because recovery needs it where nobody checks.

## Consequences

- A click in a contained computer goes straight to it.
- A route with a checker adds one plugin in and out, about the same again as the core loop (expected, not measured).
- A click whose effect nobody can tell, such as a "pay" button on a web page, is not caught by the default. The documents for users have to say so.
- What must hold whatever the hand is belongs at the door of a [box](0012-sluice-is-the-door-of-each-box-we-close.md), whose gateway gives no write token without a yes. A phone or a robot has no door.
- A unit that the spec does not call contained is asked about for every command, file written and click, unless a hold covers it.
- The default rests on the kind and on the spec: a kind that says too little, or a unit wrongly called contained, is not asked about.

## Signs the decision was wrong

- Harm comes from actions on routes with no checker, which a check on every action would have stopped.
- People turn the default approval off because it asks too often.
- A rule has to change an action's content, not only allow or refuse it.
