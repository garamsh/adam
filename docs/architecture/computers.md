# Computers

Governs how a body uses computers: the MICA connection, the PC sandbox, the two kinds of computer and identity.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The [PC's own sandbox](#the-pcs-own-sandbox) is built for Linux; nothing else described here is.

The Computer contract, which is MICA's own for a person's program as much as for Adam, its devices and MICA's drivers are [MICA's design](https://github.com/garamsh/mica/blob/dev/docs/architecture/target.md).

## Current decisions

### The MICA connection

A body reaches a MICA computer through a [connection](devices.md#connections) that speaks MICA's Computer contract and registers `monitor`, `pointer`, `keyboard`, sound, `elements`, `command` and `files`. MICA's session has devices of its own, and the connection translates.

- The connection gets a credential, or on one host a socket of its own, that opens only the computers its spec names, in the role agent only. MICA's side of this is in [its design's pull request](https://github.com/garamsh/mica/pull/1378).
- Both sides use the same outside standards: pixels of a named picture, evdev key codes with the text beside them, nanoseconds, PCM. So translating is renaming, not computing.
- Frames are not copied. MICA hands its sealed, read-only slots as descriptors on its Unix socket; the connection hands the same descriptors on, and gives a slot back to MICA when Adam's last reader is done. This holds when the format is one that the kind lists; otherwise, and over a network where the picture must be decoded, the connection writes into slots of its own.
- Drift is caught in this repository, since MICA knows nothing of Adam: the connection's tests run the `monitor`, `pointer` and other suites through the real connection against MICA's published fake, for the pinned MICA release and, every night, for its latest.
- The cost is one more process on the path: expected about 10 µs each way from the [measurements](speed.md), and measured in [step 9](order.md#the-steps).

A position is in pixels of a named observation. The computer converts, so scaling never reaches the brain.

### Commands and files in v0.1.0

Until MICA has its session, the MICA connection registers `command` and `files` only and uses MICA's node API v1: `exec`, and file read, write, patch, remove, list and search.

What follows was read in MICA's source at commit `a9ba9847023499b5215c592aaf834fdb73860608`. The ways built on it have not been run. **Trying them on a real MICA computer is the first piece of work on this connection** ([step 3](order.md#the-steps)), before anything else of it is built.

**A command outlives the connection.** MICA kills the process of an `exec` when nobody reads its output any more, and an `exec` cannot be attached to again. So the command does not run in the `exec`:

1. The `exec` runs a small shell script. It makes a folder named by the action's repeat key and [sending number](core.md#open-actions-after-a-loss), and brings it to the disk. If the folder exists, the script ends and starts nothing.
2. The script starts a supervisor in a session of its own, with no open descriptor of the `exec`, and ends once it has read the command's process group, which the command waits for before it runs. The `exec` ends with it.
3. The supervisor writes down who it is. Then it makes the **start mark** in the folder: one name that only one can make, with the maker in it, brought to the disk. Only if it made the mark does it start the command, in a process group of its own, with the output going into the folder. If the mark is there, it ends.
4. When the command ends, the supervisor writes the exit status to a new file and renames it, so that a status is there whole or not at all.

- **Following it.** The connection reads the output and the status from the folder, from where it stopped, and does the same after a loss. A signal goes to the command's whole group.
- **One `exec` follows all commands of a computer.** MICA runs only 16 `exec`s at once, so one that follows each command would leave no room for a stop. The connection also keeps the number of its own short `exec`s small, with places that only stops take. Two bodies on one computer can still run more together than it takes; an `exec` refused for that number ran nothing and is sent again shortly. Another failure of an `exec` is not sent again, since the command in it may have started.
- **Is it alive?** The supervisor writes its process number, its start time and the computer's boot id. Only all three together count, since process numbers are used again.
- **What the connection answers** when the core [asks for an open action](core.md#open-actions-after-a-loss), and how it finds out itself when an `exec` gave no clear answer:
  1. If there is no folder, it makes the folder, so that an `exec` still on its way starts nothing.
  2. If there is no status, it tries to make the start mark itself. If it made it, now or at an earlier asking, no supervisor can start the command any more, and the answer is "not started".
  3. If the supervisor made it: a status is the end; a living supervisor is "running". With neither it looks for the status once more, since the supervisor may have ended just then, and only then answers "unknown", which makes the end `uncertain`.

  When it found this out by itself, "not started" goes to the core as a report of its own, with the [same promise](core.md#open-actions-after-a-loss), and not as `failed`.
- **A halt after an end nobody saw.** What is left of a command that ended `uncertain` may still run, so a halt names it as well, until the core lets go of the end. A connection that started again knows such a name only where the core asks about it.
- **What an ended command left behind.** A halt stops it while its process group lives. A cancel answers that the command ended and leaves it. A written status ends a command only when its supervisor is gone too: until then a cancel signals it as well. A supervisor that has ended is gone, also while nobody has collected it: the first process of a computer may collect none, and the command's end would never come.
- **A halt needs no file of a command whose group the connection learned.** It keeps each command's group while it runs and goes by that before the folder, so a command that removes folders, its own or all of them, does not keep others running.
- **After a new start of the connection** that knowledge is gone. Where it then finds no folder of a command it did not start, it does not take the command for stopped, and the command may run on. It learns the group of one that still has its folder when it asks about it.
- **Is the group still the command's?** While its first process lives, the start time and the boot id tell. One that ended and that nobody has collected yet does not run, but still holds the number, so what is left in the group is the command's. After that the number can go to another group, so only a process that carries the command's name in its environment counts, from before the `KILL` too, which also reaches what was in the group at the signal. Processes that dropped the name, or that run as another user, get no signal: nothing confirms they are the command's, so a halt cannot signal them.
- **A halt that cannot signal a command** is still answered with `HaltDone`, which names the action unless its end is known. Without an answer the core would kill the plugin, and what it knows of the other commands would be lost.
- **A cancel or a halt before the start mark** tries to make the mark, as in step 2. If it made it, the command never starts and the action ends `cancelled`. If the supervisor was faster, the command gets the signal, also when the supervisor has the mark and the command is not there yet: then as soon as it is.
- **Where the folder is.** On a disk of the computer that stays over a restart, never on one in memory: with the folders gone, a repeat would run a command again. The random mark of the computer's [identity](devices.md#registration) is in the same place. The connection checks the place when it registers the computer and refuses one without it, or without `sh`, `setsid` and an `ln` that knows `-T`. By default it is `.adam` in the working folder, which may be all that stays when the computer is paused. What cleans that folder, such as `git clean -fdx`, takes the outputs of ended commands with it; where the computer keeps another place, set `state` there.
- **Another memory.** Each `exec` that starts, stops, asks or follows compares the mark first and does nothing where it is another. The connection then registers what it finds under its new identity and says no more of the work before. A command can write the mark, so a halt still names the commands from before it.
- **Two bodies on one computer** may use one folder: a [repeat key](core.md#actions) begins with a random prefix of the body's own, so their folders never meet, and a halt names only the sendings of its own body. The setting `state` keeps their folders apart where that is wanted.
- **While the computer cannot be reached** the action stays open. The connection registers a computer only when it can reach it, so the core asks when there can be an answer. After [15 minutes](core.md#open-actions-after-a-loss) the end is `uncertain`, and the core takes the computer out. The command may still run. When the computer is back, the core asks once more, before it sends anything new there, and the brain hears what came of it.
- **A disk set back to an older state** has the same mark but has lost newer folders. The core then writes `uncertain` for every action it had heard of. One gap is left: a command that ran and of which nothing had been heard before the disk was set back. Whoever sets a disk back stops the body first.
- **When it is deleted.** Not before the core has [let go of the end](core.md#open-actions-after-a-loss). After that the output stays for the model for 7 days, or until all of them hold more than 1 GB, the oldest first. The folder itself stays, empty, for the 7 days, against an `exec` that comes very late.
- **When its conversation is forgotten**, all of it goes at once. The connection leaves a mark with the [prefix](core.md#actions) of the conversation first, before which a supervisor stops as before a start mark that is taken. So an `exec` that comes late starts nothing. Then it kills what runs, and removes the folders, the outputs and the temporary files of writes. The mark stays for 7 days. Where a process is left that it cannot tell to be the conversation's or not, the computer counts as not done, and the core asks again.
- **While nobody is connected** MICA does not count the computer as in use, and may pause it with the command in it. The command then stands still and goes on at the next call. It is not lost, but it takes longer.
- The end of the action names the path of the output. What a command reports is the guest's word, not proof.
- **What the computer says is bounded and checked.** A command can change every file the connection reads, so the connection takes no more of an answer than the longest right one and accepts only the right shape. What it cannot read of one command ends that command `uncertain`. Whatever one command makes of its files, the stop, the cancel, the output and the end of another are not delayed: each name is stopped by itself and within a time limit, a file is read only if it is a regular file and no link, without waiting and up to a size, and a question about one command is not waited for by the following of the others.

**A file changes only from the content the brain saw.**

- To change a file the connection sends MICA's `patch` with the digest of the old and of the new content. A repeat finds the new content and succeeds; a file with any other content is refused.
- `patch` opens only a file that exists, and MICA's whole-file write replaces whatever is there. So **a new file** is written whole under a temporary name in the same folder, made from the repeat key, and an `exec` then gives it its real name by a hard link and removes the temporary one. The link is made with `ln -T`, which fails if the name exists, also when it is a folder; without `-T` it would be made inside that folder. A temporary file left by a crash is removed when the action is sent again or its key is settled; the connection notes where it is beside the folders of the commands. After a loss nobody asks for a write: its end is `uncertain`, and the brain [reads the file](brain.md#resuming-work). When the name exists, the digest decides: the wanted content is `done`, any other is refused.
- To remove a file, an `exec` compares its digest and removes it. A program in the computer could change the file between the two, or a folder above it. The same small gap is in `patch`, which keeps out only other calls of MICA, and in `list` and `search`, which follow a link put at the folder's path after it was looked at.
- MICA does not say that a file changed under a read ([mica#1503](https://github.com/garamsh/mica/issues/1503)), so after a `read` an `exec` takes the file's digest, and the file is read again until that is the digest of the bytes read, or the action fails. Where the user of an `exec` cannot read the file, a second read over the node API takes the `exec`'s place. As in the [PC sandbox](#the-pcs-own-sandbox), a write already under way may be seen halfway.
- **The setting `folder`** narrows `files` to that folder; without it `files` reaches the whole computer. A path outside it is refused as `no right`, and so is a link in it that leads outside: where a link leads decides, not its name. A `state` set outside the folder puts the output of a command where `files` cannot read it.
- **It is not a security boundary.** A command reaches outside the folder. The boundary is the computer itself.
- **What stays open.** In MICA's source at `v0.4.0-rc.2`, a read, a write and a patch follow no link at any part of the path, and the scripts that remove a file or name a new one hold to the folder they entered. `list` and `search` follow a link put on their path after it was looked at, so they can then name what is outside. A hard link in the folder to a file outside it cannot be told apart.
- **The node API reads more than the user of a command.** Measured on a MICA computer: a file that the user commands run as cannot read is still read by `files`.
- A new file and each new folder on its path get the user that commands run as. Without a named owner MICA gives them to root, and a new folder is closed to all others.
- MICA refuses to read or patch a path that passes a symbolic link. The connection answers with where the link leads. The [PC sandbox](#the-pcs-own-sandbox) does the same, so that a brain meets one rule.

The node API wakes a sleeping computer at each call, so the refusal as `asleep` ([failure](failure.md)) comes with the session. In the next version `process` replaces `exec` and the folder. The kinds do not change.

### A person at the computer

- A person at the device wins at once. `acquire` states a role, person or agent, that the policy has to grant, so the computer knows which is which.
- A person's first input raises the generation, lets go of the agent's held keys and refuses its later actions until the person releases, or has been still for a time the lease names.

### Two kinds of computer

The body and its computer are two identities with separate rights. The body may reach its models and its computers.

| | plain | engine inside |
|---|---|---|
| For | every brain outside the computer | Claude Code, Codex |
| Model hosts | none | one named route, with a list of models and a spending limit; in a cluster, [open](order.md#open-questions) |
| Login of a subscription | never | only one the person makes there themselves |
| If a page captures it | it gains no model and no other computer | it can spend on that route up to the limit; accepted |

A computer of the kind engine inside is shared with no other brain. On a PC without MICA it is Adam's OS sandbox.

Wherever a person signed in, in a MICA computer as on a PC, a captured engine also holds the person's login. We set no limit on that login, and it can be sent to any host the engine's door allows. On a PC the engine can also change or delete the folder it was given, with no checker asked. It gets a folder made for the agent unless the person chooses their own.

### The PC's own sandbox

- A light computer without a VM: bubblewrap on Linux; on macOS it is not built. It cannot sleep: there is no VM to keep, and an idle sandbox is ended and started again.
- It is Adam's default computer and lives in this repository, so Adam alone runs on a PC.
- It starts from garam's `hostworkspace`.
- It is a [connection](devices.md#connections) that registers `command` and `files`. It does not serve MICA's Computer contract and needs no protocol of its own on the wire. It asks the [launcher](plugins.md#launcher) to open a box with the files the spec names, one for each command, under the action's repeat key. The launcher goes by the same steps as above, with the folder on the PC's disk, a supervisor in the box and the same start mark. So a command outlives the connection and the launcher here too, and is not started twice.
- `files` works from the connection's own box, which has the folders of the commands at the same places. Changes to files run one after another in the order they came, and a look at a file waits for the changes before it. None holds up a command, a cancel or a halt: one that has begun is finished, since half a write helps nobody, and one that waits ends without a change.
- A `read` gives the content and the digest from one reading of the file, and reads again when a change begins meanwhile. It cannot see a write that was already under way: the kernel stamps a write when it begins, so the read may see it halfway. A `write` or `remove` in the PC sandbox therefore first waits for the writes under way, by setting the rights the file has, which on Linux takes the lock a write holds while it copies; the digest of a half is then refused. This does not reach a store through a mapping or a file of another user, and a change that comes between the compare and the change is still lost, the gap that a computer of MICA [has too](#the-mica-connection).
- When the launcher is away, the connection keeps what comes, says that the unit is out of reach, and asks again when it is back. A cancel or a halt that comes before the launcher was asked keeps the command from being asked for.
- It is [contained](core.md#lasting-actions) only with a folder made for the agent. It registers an identity that the launcher makes when it makes that folder. A person's own folder has only the [mark](devices.md#registration), so it is never contained.
- The [approval checker](core.md#lasting-actions) is off until it is turned on: by one line in the body's spec, or by one option of the command line on a PC. With it on and a person's own folder, the command line asks once for a hold with patterns.

### macOS

**No body runs on macOS.** It was tried once, on 2026-12-31, at `b487af02040f77f7d73b4af732a2d633fa9e151d` on a runner of GitHub with macOS 26.7.3 on Apple silicon. No check in CI repeats it.

| Part | On macOS |
|---|---|
| `adam-launcher`, `adam-wrapper` | do not build: the boxes are written for Linux |
| `crates/adam-sdk`, and so `adam-core`, `adam-mica`, `adam-arm`, `adam-conformance` and `adam-fake-sound` | do not build: the SDK sets two options of a socket that macOS does not have. What else is missing behind that was not seen |
| `crates/adam-stability` | does not build: the number of a device has another type there |
| `crates/adam-contract` | builds, and its tests pass |
| `adam`, `adam-brain-llm`, `adam-brain-voice`, `adam-sandbox`, `adam-tools` | build. The tests of the command line, the LLM brain, the PC sandbox's connection, the tool servers and the voice brain that need no launcher and no program in Rust pass |
| the Go SDK, `pkg/sdk` | builds, and the tests of `frame`, `kind`, `plugin` and `receive` pass. One test of `descriptor` fails, `TestReader_OpenFilesThatDoNotFitEndTheConnection`, and those of `conformance` do not build |
| `adam run` | ends at once and says which program is missing |

So on macOS a person can work on a plugin in Go, and needs Linux to run it. Making a body run there is [adam#71](https://github.com/garamsh/adam/issues/71).

### Identity

- A token names the owner (`sub`) and the agent acting (`act`), for one audience, for 10 minutes, bound to a key the gateway holds (garam's bot identity standard, of 2026-12-21).
- Alone, Adam and MICA use a local socket's peer identity or an operator's certificate authority.
- Rights are decided when a device is acquired, not per click, by the policy server (OpenID AuthZEN), or by the cluster's RBAC or the built-in rule where there is none.
- Each renewal of a lease carries a fresh token. The computer checks the token's binding to its key and asks the policy again, so a lost right ends the lease within one renewal.
- Keys, the network and what sluice needs are under [boxes](boxes.md).

## Rationale

- The PC sandbox lives in Adam so that Adam alone runs on a PC.
- The two kinds keep a model route out of a computer that does not need one.
- VNC as the device contract was rejected: screen and hands on one link, no observation number, a 55 ms loop.
- [ADR 0006](adr/0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md): connections, and why the two sets of messages.
- [ADR 0007](adr/0007-an-engine-that-acts-by-itself-runs-behind-a-brain-plugin-outside-every-route.md): engines inside and their login.

## Open questions

- How an element tree and a screen are joined under one observation is answered with the `elements` driver ([step 12](order.md#the-steps)).
- How the boxes are made on macOS, where [no body runs](#macos). [What Seatbelt closes](evidence/seatbelt.md) was measured: the network, files and programs outside a box, but it has no first process, no places, no loopback and no memory limit of its own, and leaves the environment of other processes open. The way is decided in [adam#71](https://github.com/garamsh/adam/issues/71).
- Tools that a person installed outside `/usr`, by a version manager for example, are not in a box. A folder of the spec can bring them in read-only, but each command then has to set `PATH`. The spec may later get a place for more of `PATH`; a new field breaks nothing.
- How the cluster's RBAC tells the roles person and agent apart when there is no policy server: the role is asked for as a resource of its own at `acquire`, and the exact names are settled in [step 8](order.md#the-steps).
