# Core

Governs the core of a body: events, delivery classes, time, actions, stop and the journal, and holds the place of the action check.

This is the accepted design for v1.0.0. Nothing described here is built.

## Current decisions

### What the core does

- The core is written in Rust. It routes events, keeps the queues, writes the journal and supervises plugins.
- What the core does with devices beyond routing their events: This part is being decided.
- It knows no AI, screen or robot: only streams and action types that [plugins](plugins.md) declare.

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
- The answer is accepted or refused, then progress, then one end: done (with what was really applied), failed, cancelled, expired or `uncertain`.
- An `uncertain` action is never repeated. The brain looks again.

### The check

This part is being decided.

### Journal

- The intent is written to the journal before an action marked lasting (delete, send, pay, move an arm), so a crash leaves a record.
- Reads and pointer moves are not journalled one by one.
- How an action is marked lasting: This part is being decided.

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
- The ADR on the check has the number 0005 kept for it. This part is being decided.

## Open questions

- The exact fields of events and actions: [step 1](order.md#the-steps).
- What recording costs on an idle machine has not been [measured](evidence/fast-path.md#6-recording-every-event).
