# Failure

Governs what the system does on sleep, wake and failure.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. Nothing described here is built.

## Current decisions

| What happens | What the system does |
|---|---|
| Body idle | brain state and cursor are saved and the process may end; the host starts it at the next input |
| Computer idle | it sleeps by its own rule; a watch alone does not keep it awake (written into the capability, since garam's node API v1 counts every call as use). An open `ask` does not either. `acquire`, a look and the base calls wake it; a device action on a sleeping computer is refused as `asleep` |
| Computer wakes or is copied | the generation is raised, streams are reopened and the first frame is sent; the brain looks before it acts |
| Connection dies, or its thing is unplugged | its devices go neutral and their numbers are dead, it restarts with growing delay and registers again under the same names, with new numbers and the same routes; the core then [asks it for its open actions](core.md#open-actions-after-a-loss), which are `uncertain` only when it cannot tell; an approval is void if the thing now behind a name has another identity, or gives none |
| Halt | every waiting `ask` and unused approval is void |
| A plugin stops reading | it is ended |
| A cursor older than the events kept | answered `expired`, with the present state |
| A checker dies | its routes refuse until it is back; other routes go on |
| Brain dies | devices go neutral; it restarts from its last state with the inputs since then |
| Core dies, or a connection loses it | the connection makes its devices neutral and stops renewing outside; leases run out in the devices; on start, intents without an end stay open, and the core [asks each connection](core.md#open-actions-after-a-loss) for them when it registers |
| Network to the computer lost | the same as a lease lost; no queued click is delivered late. A command that runs stays open until the computer answers again, or the time for that is over |
| Launcher dies | whoever started it starts it again; it reports what still runs and what ended meanwhile |
| A sluice down | nothing leaves the boxes of that product on that machine, so brains that call a model wait; local work goes on. The product it belongs to starts it again |
| A device that can act outside a box is on the machine of a brain that [holds a key](boxes.md#the-key-of-a-model-api) | the launcher refuses the start of the body, or the device when it is added later |
| A brain is asked for a model its spec does not list | the brain plugin refuses before any request leaves |
| A model API refuses the key, or its connection ends | the brain plugin reports it, and the report does not hold the key |
| Disk full | lasting actions and `ask` are refused; the loop goes on |

For a `command` device, neutral after the loss of a brain or of the core means that no new command starts. One that runs goes on, and its output is kept for the brain that comes back. `halt` signals it.

The conformance suite kills the brain, the core and the plugin program in turn.

### What has to pass

These tests block the release of v0.1.0 and the move of the cluster bots ([order](order.md#what-blocks-a-release)). All but the last pass before the first bot is tried, and that bot is the last one. All but the last use a fake model that replays a fixed script, so a failure is Adam's and not the model's. The script takes 50 inputs, runs commands that each add one line to a file, and edits files.

| What | Test | Passes when |
|---|---|---|
| Restart, no loss | `kill -9` at a random moment: brain, core, launcher, each connection, and the whole body at once, 300 kills in all | every input is answered once, every end is in the brain's log, and the final files are the ones of a run without a kill |
| No action twice | the same run counts the lines each command added | no command ran twice by itself; each end that could not be known is `uncertain` and was told to the brain |
| A plugin hangs | `SIGSTOP` to each plugin in turn, 20 times each | it is ended within 10 s, its devices are neutral, it is started again and the work goes on; other plugins never wait for it |
| The core hangs | `SIGSTOP` to the core, 20 times | whoever started the body ends and starts it again within 30 s, and nothing is lost |
| Halt | `halt` during a command, with 1,000 events queued, 100 times | the command's group is signalled within 1 s, and nothing starts until `resume` |
| The model's API fails | the fake API gives 429, 500, 529, a stream cut in the middle and no answer | the work goes on when the API is back, and no action was sent from a cut answer |
| The network is cut | the link to the computer is cut for 5 s, 60 s and 10 min during a command | the end of the command is known, or it is `uncertain`; it did not run twice |
| Disk full | the body's disk is filled, then freed | nothing that was accepted is lost; new input is refused while the disk is full |
| Long run | 72 h of the script, with an idle body stopped and started every hour | memory, open files and disk use level off, and no process is left over |
| A real bot | one cluster bot for 7 days with a real model | no person had to restart it, and no work was lost |

- 300 kills with no failure mean that the true rate is under 1% with 95% confidence (3 / 300).
- CI runs each test in a short form for every pull request that touches code. The full numbers are run on the commit that is released.

## Rationale

- [ADR 0004](adr/0004-events-are-delivered-by-class-and-time-comes-from-the-body.md): a lost connection shows as a gap and never replays a click.
- An outcome that cannot be known is `uncertain` and is not repeated ([core](core.md#open-actions-after-a-loss)).
- [ADR 0003](adr/0003-one-brain-holds-a-device.md): the device's own limits cover a hung brain.

## Open questions

- A restore across a change of VMM is tested in [step 13](order.md#the-steps).
- The time to the first whole frame after a wake has [not been measured](speed.md).
