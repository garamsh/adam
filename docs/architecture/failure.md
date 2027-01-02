# Failure

Governs what the system does on sleep, wake and failure.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The rows of [what has to pass](#what-has-to-pass) that have a test are in [`core/linux/tests/rows.rs`](../../core/linux/tests/rows.rs) and, for the MICA connection, in [`parts/mica/tests/whole_body.rs`](../../parts/mica/tests/whole_body.rs); CI runs both for every pull request that touches code. Neither file has the long cut, the cut network or the real bot, and their stops at each write leave the brain out. The launcher is also stopped at each of its writes ([`kill.rs`](../../run/launcher/tests/kill.rs)), and so is the MICA connection ([`stop_points.rs`](../../parts/mica/tests/stop_points.rs)).

## Current decisions

| What happens | What the system does |
|---|---|
| Body idle: no task and no open action | brain state and cursor are saved and the process may end; the host starts it at the next input |
| Computer idle | it sleeps by its own rule; a watch alone does not keep it awake (written into the capability, since garam's node API v1 counts every call as use). An open `ask` does not either. `acquire`, a look and the base calls wake it; a device action on a sleeping computer is refused as `asleep` |
| Computer wakes or is copied | the generation is raised, streams are reopened and the first frame is sent; the brain looks before it acts |
| Connection dies, or its thing is unplugged | its devices go neutral and their numbers are dead, it restarts with growing delay and registers again under the same names, with new numbers and the same routes; the core then [asks it for its open actions](core.md#open-actions-after-a-loss), which are `uncertain` only when it cannot tell; an approval is void if the thing now behind a name has another identity, or gives none |
| Halt | every waiting `ask` and unused approval is void; the halted state is on the disk and outlives the core |
| A plugin stops reading | it is ended |
| A brain hangs or dies while it reads a picture | its [slot](core.md#large-data) comes back with its end; meanwhile the connection draws into the others, and another brain that gets the device sees pictures |
| A person takes the devices of a computer | what the brain holds goes up, what runs ends with a reason of its own, and every action is refused until the person lets go; then the brain looks again, since the [generation](core.md#who-looks-at-an-action) is raised |
| A plugin breaks the contract | it is ended, and its state says how |
| A cursor older than the events kept | answered `expired`, with the present state |
| A checker dies, or gives no verdict within 2 s | what waited for it was not sent, and the brain is told to try again; the devices it stands before are not reachable until it is back; other routes go on |
| A [seat](plugins.md#seats) goes to another brain | its devices go neutral as after the death of a brain, and the other brain can use them when the connection has said so. A connection that does not answer in 3 s hangs |
| Brain dies | devices go neutral; it restarts from its last state with the inputs since then |
| Core dies, or a connection loses it | the connection makes its devices neutral and stops renewing outside; leases run out in the devices; on start, intents without an end stay open, and the core [asks each connection](core.md#open-actions-after-a-loss) for them when it registers. A unit that acts outside a box is registered again only when the launcher [allows it again](plugins.md#the-launcher-on-linux). What it left running goes on, and a brain with a key can start by itself [beside that](boxes.md#the-key-of-a-model-api). The new launcher, of `adam.launcher.v1beta2`, ends the plugins when no core is connected again within 60 s; the commands go on |
| Network to the computer lost | the same as a lease lost; no queued click is delivered late. A command that runs stays open until the computer answers again, or the time for that is over; then it is `uncertain`, and the core [asks once more](core.md#open-actions-after-a-loss) when the computer is back |
| Launcher dies | whoever started it starts it again; it reports what still runs and what ended meanwhile; a command it had not started [never starts later](plugins.md#launcher) by itself. Until then no plugin of the body starts, and the units of its core [stay as they are](plugins.md#the-launcher-on-linux) |
| Launcher hangs | the core gets no answer for 15 s and says so in the body's status; whoever started the launcher ends it and starts it again |
| A plugin does not answer a halt | it is ended after 3 s and started again, and what still runs is [stopped](core.md#stop) then. Until it has said what became of an action, the halt's state names it |
| A connection dies, or its link is cut, between a cancel or a halt and the signal | the core [sends the stop again](core.md#stop) when the unit is back, also after `resume` |
| A halt while the unit is out of reach, after the end of its command was written as `uncertain` | the command is in the halt's list all the same; when the unit is back and says that it runs, the core [stops it](core.md#stop), also after `resume` |
| A sluice down | nothing leaves the boxes it serves: on a PC those of its body, on a node those of all bodies there. Brains that call a model wait; local work goes on. On a PC the body's launcher starts it again, on a node MICA or Adam's own chart |
| A device that can act outside a box is on the machine of a brain that [holds a key](boxes.md#the-key-of-a-model-api) | the launcher refuses the start of the body, or the device when it is added later |
| A brain is asked for a model its spec does not list | the brain plugin refuses before any request leaves |
| A model API refuses the key, or its connection ends | the brain plugin reports it, and the report does not hold the key |
| Disk full | new inputs, `ask` and every action that needs an [intent](core.md#what-stays-in-the-core-on-every-route) are refused. The LLM brain waits, since it cannot write its next record. The core's own loop goes on: events, `cancel` and `halt`. A `resume` is refused until there is room. For the ends of open actions the core has set room aside beforehand, so they are kept; when there is room again, all goes on by itself |

For a `command` device, neutral after the loss of a brain or of the core means that no new command starts. One that had not started yet is closed as "not started", not as cancelled, so that the brain that comes back sends it again. One that runs goes on, and its output is kept for the brain that comes back. `halt` signals it.

The [suites of the Link contract](../../tests/conformance/link/README.md) kill the program that they check and start it again.

### What has to pass

These tests block the move of the cluster bots. All but the last two, the long run and the real bot, also block the release of v0.1.0 ([order](order.md#what-blocks-a-release)); neither of those two blocks a release of any version. All but the last use a fake model, so a failure is Adam's and not the model's.

- **When.** On one PC, with the PC sandbox, at the end of [step 2](order.md#the-steps). The rows with a cut link run the real MICA connection against the [fake node API](../../parts/mica/tests/fake_node) of the MICA connection's tests. The parts that need the tool server connection come at the start of step 3, before the first bot is tried. That bot is the last row.
- **The real bot.** Before v0.1.0 one bot on Kubernetes (k3s) works on Adam by commands and files, and the setting takes it back ([step 3](order.md#the-steps)). Its 7 days go on after the release, and what they find is mended in v0.1.1. No other bot moves before the row passes.
- **The script** takes 50 inputs, runs commands that each add one line with a number of its own to a file, and edits files. One command in ten outlasts the time `run` waits.
- **The fake model has one branch.** When a command ends `uncertain`, it counts the command as running, and looks. Each command holds a lock on a file of its own for as long as it runs, and the look tries that lock before it reads the file. A lock that is held says that the command runs. Only a lock that is free, with the line not there, says that it does not run any more, and only then does the model ask for a new command that adds the line. A real model is told to look before it repeats.
- Each line holds the number alone, so a command that ran twice shows as a number that is there twice. The repeat keys are read from the body's events, `action_sent` with its key and sending number.

| What | Test | Passes when |
|---|---|---|
| Restart, no loss | `kill -9` at a random moment, 300 times for each target: brain, core, launcher, each connection, and the whole body at once | every input is answered once, every end reached the brain, and each number is in the file once, and the edited files are those of a run without a kill |
| Restart at each write | brain, core, launcher and each connection are stopped before and after each single write to the disk, once for each place in the code that writes. The launcher is also stopped right after it has started a process, and the supervisor of a command before and after the start mark | the same |
| Forgetting goes on | brain, core, launcher, the connection and the whole body are killed at a random moment of a [forgetting](core.md#forgetting-a-conversation), 50 times each. The row above also stops the core and the launcher at each write of one | no file of the body holds a text of the conversation, the next one tells the model nothing of it, and the files in the computer are as they were |
| A cancel before the start | the brain is killed after a command was accepted and before it starts, `cancel` is given, and the brain comes back | the command never runs, the brain writes "not run" and settles the key, and the body becomes idle |
| A slow start | the supervisor is held before the start mark, the part that sent the start is killed, and the supervisor is let go after another has taken over | the part that takes over says that the command runs, and the held supervisor starts it once. Held past the time in which the command may start, it does not run and ends as stopped |
| A long cut | the link to the computer is cut for 20 min during a command of 30 min | the command is `uncertain`, the brain is told when the computer is back that it runs, and later its end; it is not started a second time |
| No action twice | the same runs look at the numbers in the file and at the repeat keys in the events | no number is there twice, and no action that has an [intent](core.md#what-stays-in-the-core-on-every-route) was sent twice under one key with one sending number; each end that could not be known is `uncertain` and was told to the brain. A run in which nothing was `uncertain`, and no command that was called still running turned out [not started](brain.md#resuming-work), sends the model the same requests as a run without a kill |
| A plugin hangs | `SIGSTOP` to each plugin in turn, 20 times each | it is ended within 10 s, its devices are neutral, it is started again and the work goes on; other plugins never wait for it |
| The core hangs | `SIGSTOP` to the core, 20 times | whoever started the body ends and starts it again within 30 s, and nothing is lost |
| Halt | `halt` during a command, with 1,000 events queued, 100 times; in half of them the core is killed after the answer | the command's group is signalled within 1 s, and nothing starts until `resume`, nor anything of the halted task after it. The same holds, but for the 1 s, when the connection is killed or its link cut between the halt and the signal, with a `resume` before it is back, and when the link was cut for so long that the command had ended `uncertain` before the halt |
| The model's API fails | the fake API gives 429, 500, 529, a stream cut in the middle and no answer | the work goes on when the API is back, and no action was sent from a cut answer |
| The network is cut | the link to the computer is cut for 5 s, 60 s and 10 min during a command | the command went on, its end and all of its output arrive after the cut, and it did not run twice. `uncertain` counts as a failure here, since the computer never stopped |
| Disk full | the body's disk is filled, then freed | nothing that was accepted is lost, the ends of the running commands neither; new input is refused, `halt` works, and the work goes on without help when there is room |
| [Long run](#the-long-run) | 4 h of the script, with an idle body stopped and started every hour and finished commands and calls kept for 30 min | memory, open files, disk use, what the launcher keeps of commands and the core's journal level off, and no process is left over |
| A real bot | one cluster bot for 7 days with a real model | no person had to restart it, and no work was lost |

- 300 kills of one target with no failure mean that its true rate is under 1% with 95% confidence (3 / 300). Random moments miss a short gap between two writes; the row "at each write" is there for those.
- A test of a row runs in a short form in CI for every pull request that touches code. The full numbers block no release: [`stability.yml`](../../.github/workflows/stability.yml) runs them after the release, on the tag of each `-rc` and each final version, and of no `-dev` one. The [long run](#the-long-run) goes first and the other rows after it, so that one runner at a time is taken. Nothing waits for them, and a run that does not pass opens one issue for its version.

### The long run

- **It blocks no release.** The short rows find faults. The long run finds slow growth, which the next version can mend.
- **When it runs.** By itself, once, on the tag of each release that is no `-dev`, after the release has published ([`release.yml`](../../.github/workflows/release.yml)). The release and the checks on `dev` do not wait for it. By hand it also runs for less time, such as 10 min ([`stability.yml`](../../.github/workflows/stability.yml)).
- **Why hours are enough.** The body is started again every hour, so memory and open files show between two starts what they would show in any longer run. What adds up is what stays on the disk, and that stops growing once the oldest of it is older than the time for which things are kept.
- **Why that time is set.** It is 7 days by default, which no run on a hosted runner reaches. The row makes it 30 min and runs for eight times as long, so that the deleting is part of what passes: without it what is kept grows to the end.
- **What levels off means.** The mean of the last quarter of the samples is at most a fifth above that of the second. The disk is counted as the blocks and inodes it takes, since most of what is kept has no content.

## Rationale

- [ADR 0028](adr/0028-v0-1-0-waits-for-neither-7-days-of-a-bot-nor-an-openpgp-signature.md): why the long run takes hours, and why the 7 days of the real bot come after the release.
- [ADR 0036](adr/0036-neither-the-long-run-nor-the-days-of-a-bot-block-a-release.md): why the long run and the days of the bot block no release.
- [ADR 0039](adr/0039-the-stability-run-follows-each-release-candidate-and-release.md): why the full numbers run by themselves after a release candidate and a release.
- [ADR 0004](adr/0004-events-are-delivered-by-class-and-time-comes-from-the-body.md): a lost connection shows as a gap and never replays a click.
- An outcome that cannot be known is `uncertain` and is not repeated ([core](core.md#open-actions-after-a-loss)).
- [ADR 0003](adr/0003-one-brain-holds-a-device.md): the device's own limits cover a hung brain.

## Open questions

- A restore across a change of VMM is tested in [step 13](order.md#the-steps).
- The time to the first whole frame after a wake has [not been measured](speed.md).
