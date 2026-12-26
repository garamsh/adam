# Failure

Governs what the system does on sleep, wake and failure.

This is the accepted design for Adam v0.1.0. Nothing described here is built.

## Current decisions

| What happens | What the system does |
|---|---|
| Body idle | brain state and cursor are saved and the process may end; the host starts it at the next input |
| Computer idle | it sleeps by its own rule; a watch alone does not keep it awake (written into the capability, since garam's node API v1 counts every call as use). An open `ask` does not either. `acquire`, a look and the base calls wake it; a device action on a sleeping computer is refused as `asleep` |
| Computer wakes or is copied | the generation is raised, streams are reopened and the first frame is sent; the brain looks before it acts |
| Connection dies, or its thing is unplugged | its devices go neutral and their numbers are dead, running actions are `uncertain`; it restarts with growing delay and registers again under the same names, with new numbers and the same routes; an approval is void if the thing now behind a name has another identity, or gives none |
| Halt | every waiting `ask` and unused approval is void |
| A plugin stops reading | it is ended |
| A cursor older than the events kept | answered `expired`, with the present state |
| A checker dies | its routes refuse until it is back; other routes go on |
| Brain dies | devices go neutral; it restarts from its last state with the inputs since then |
| Core dies, or a connection loses it | the connection makes its devices neutral and stops renewing outside; leases run out in the devices; on start, intents without an end are `uncertain` |
| Network to the computer lost | the same as a lease lost; no queued click is delivered late |
| A sluice down | nothing leaves the boxes of that product on that machine, so brains that call a model wait; local work goes on. The product it belongs to starts it again |
| A device that can act outside a box is on the machine of a brain that [holds a key](boxes.md#the-key-of-a-model-api) | the launcher refuses the start of the body, or the device when it is added later |
| A brain is asked for a model its spec does not list | the brain plugin refuses before any request leaves |
| A model API refuses the key, or its connection ends | the brain plugin reports it, and the report does not hold the key |
| Disk full | lasting actions and `ask` are refused; the loop goes on |

The conformance suite kills the brain, the core and the plugin program in turn.

## Rationale

- [ADR 0004](adr/0004-events-are-delivered-by-class-and-time-comes-from-the-body.md): a lost connection shows as a gap and never replays a click.
- An outcome that cannot be known is `uncertain` and is not repeated ([core](core.md#actions)).
- [ADR 0003](adr/0003-one-brain-holds-a-device.md): the device's own limits cover a hung brain.

## Open questions

- A restore across a change of VMM is tested in [step 8](order.md#the-steps).
- The time to the first whole frame after a wake has [not been measured](speed.md).
