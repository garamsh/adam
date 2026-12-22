# Core

Governs the core of a body: events, delivery classes, time, actions, routes and checkers, approvals, the journal and stop.

This is the accepted design for v1.0.0. Nothing described here is built.

## Current decisions

### What the core does

- The core is written in Rust. It keeps the list of [devices](devices.md), sends each event along its declared route, and halts.
- Around that: queues, who holds a device, the journal and the supervision of plugins.
- It knows no AI, MICA, screen or robot, and it does not read an action's content.

### Events

- What a screen, page or file says is marked untrusted from source to brain.
- Every event carries: stream, sequence number, when it happened, when it arrived, clock, generation, cause (the events that led to it), source and trust.
- A client sees a gap from the sequence number.
- Exported events use CloudEvents names. The inside does not carry that envelope.
- Large data never travels in an event. The event holds a reference: a shared memory slot on the same machine, a media stream elsewhere. A slow reader gets the newest frame and cannot hold back the writer.

### Delivery classes

| Class | Rule when the reader is slow | Example |
|---|---|---|
| stop | never queued, own channel | halt, release |
| control | first, never dropped | lease lost, plugin gone |
| action, result | in order per device, never dropped, sender is told to wait | click, command, its end |
| state | latest value only | pointer position, joint angle, screen frame reference |
| stream | in order, bounded, a gap is marked | sound, command output |
| log | dropped first, counted | trace |

### Time and recording

- Time comes from the body's clock, not the wall clock, so a test can drive it.
- v1.0.0 has no recorder. A recorder is one more subscriber of the events, and the format to write is MCAP.
- An outside program, a training system included, attaches by these same contracts. Nothing is reserved for it.

### Actions

- An action names its device, type and arguments, the observation it was decided from if there was one, how long it is valid, a key that makes a repeat harmless, and the epoch of its output.
- An epoch belongs to one output: new input that cuts off speech voids the speech, not the work of a slower brain on another device.
- The answer is accepted or refused, then progress, then one end: done (with what was really applied), failed, cancelled, expired, `gone` or `uncertain`.
- An `uncertain` action is never repeated. The brain looks again.

### Who looks at an action

1. **The core, for every action**: is the number alive, does this brain hold the device, is the epoch current, has it expired in the queue. This is part of finding the way, not a check of content.
2. **A checker, only on routes that have one.**
3. **The receiver, for every action**: form, ranges, expiry, and the observation's generation, which a resize, a wake or a person's touch raises; where the device supports it, that the target region has not changed since.

### Routes and checkers

The body's spec says which connection's devices go to which brain, and which checkers stand between, in order. Most routes have none: a click in a [contained](#lasting-actions) computer goes straight through.

- **No way around.** A plugin's box holds only what the launcher put there: the core's sockets, at most one gateway socket, and the local endpoints its spec names ([boxes](boxes.md#what-a-plugins-box-holds)). It has no network and no path to another plugin. A brain names only a device; the core sends the action to the checker first. A checker sees the exact bytes and answers with a verdict: allow, deny or ask. It cannot change them, and the core forwards the bytes it held. Only the host above the body changes routes, never a brain or a plugin.
- **A checker covers a unit, unless the spec names single devices.** One computer has many hands: a rule on its pointer alone is passed by typing a command. What must hold whatever the hand is belongs at the box's [door](boxes.md), whose gateway gives no write token without a yes. A phone or a robot has no door.
- **No answer in time, or a dead checker, is a refusal.** Several run at once where the spec allows.
Two checkers ship with Adam: **rules** (allow, deny or ask by device, action type, argument pattern and taint, compiled at start) and **approval** (asks a person).

### Lasting actions

- An action is **lasting** when it cannot be taken back.
- The [kind](devices.md#kinds) says for each action type: `always` (pay, move an arm), `never` (look at a screen), or `unless contained` (a command, a file written, a click).
- The body's spec says whether a unit is `contained`: made for this agent, so that what happens inside stays inside. Without that word a unit is not contained.
- A connection may declare more actions lasting than its kind, never fewer. It cannot declare itself contained: only the host that made the computer knows.
- **A device with lasting actions gets the approval checker.** Other checkers in the spec stand beside it and do not remove it. Only the spec can, by saying so for that device.
- An action whose effect nobody can tell, such as a click on a web page's "pay" button inside a contained computer, is not caught by this, and the documents for users have to say so.

### Asking a person

- On `ask` the core stores the held action in its journal with a lifetime of its own (days, not the action's seconds), tells the host, and the held action survives sleep and restart.
- The approval names that stored action and works once.
- An approval, of an action or of a hold, is bound to the thing behind the device: a connection registers its unit with an [identity](devices.md#registration). The approval is void when the device comes back with another identity, or has none to give.
- After a yes, an action with no observation runs as stored; an action on a screen goes back to the brain with the approval, to look again and do that one thing.
- A person can also approve that a brain *holds* a device, for a stated time and within stated ranges or patterns. Inside that no question is asked, and outside it each action asks again.
- During a hold the approval checker stays on the route and compares each action with what was approved, and the device's own limits hold beside it.
- The core ends a hold and tells the route's checkers, as it tells the brain. `halt`, a person's touch or the end of the time ends the approval.
- The journal then has one intent for the hold.

### What stays in the core on every route

- **The taint mark.** The core delivered everything a brain has read, so only it can say whether something untrusted came since the last trusted input. It stamps that on each action; what to do about it is the checker's.
- **The journal of lasting actions.** The intent is written before the action leaves, so a crash leaves a record and the end can be called `uncertain`. This is about recovery, and is needed where nobody checks.
- Reads and pointer moves are not journalled one by one.

### Stop

- **Cancel** stops one action. It may be refused or come too late.
- **Halt** stops the body: queues are emptied, every device goes neutral (keys and buttons up, command groups signalled, motors as their driver defines), and it stays halted until `resume`.
- **Watchdog in the device**: a lease that is not renewed makes the device neutral by itself. It works with brain, core and network dead.
- A software stop is not a safety-rated emergency stop. A machine that can hurt someone needs its own.

A person at the computer [takes precedence](computers.md#a-person-at-the-computer).

## Rationale

- [ADR 0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md): halt has a socket of its own and actions carry an epoch.
- [ADR 0004](adr/0004-events-are-delivered-by-class-and-time-comes-from-the-body.md): delivery classes, the body's clock, sequence numbers, no recorder.
- An `uncertain` action is not repeated, because a send or a payment could happen twice.
- [ADR 0005](adr/0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md): routes, checkers, approval, and what stays in the core.

## Open questions

- The exact fields of events and actions: [step 1](order.md#the-steps).
- What recording costs on an idle machine has not been [measured](evidence/fast-path.md#6-recording-every-event).
