# Plugins

Governs what a plugin is: manifest, roles, the launcher, brains, memory and the languages they are written in.

**This describes v0.1.0.** From v0.2.0 on the parts speak [the Link contract](link.md), and the launcher below starts them. This is how the parts of v0.1.0 work. [The Link contract](link.md) replaces the roles and the seats described here, and [sizes.md](sizes.md) says how parts run where they are no processes. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The messages are defined in `contract/proto/`. Of what is described here are built the command line's part, the plugin's side of the two sockets with the receiver's check, in `old/sdk` for Rust and in `sdk/go`, the core's side of starting, watching and halting a plugin, in `old/core`, the [launcher](#launcher) for a PC with Linux, with the body's sluice, and the [launcher and the wrapper of a cluster](#the-launcher-in-a-cluster).

## Current decisions

### Manifest

- A plugin is one process. It speaks protobuf over a Unix socket, and [large data](core.md#large-data) passes by file descriptor.
- Its manifest declares: name, version, contract version, roles, the [kinds](devices.md#kinds) it offers or uses, and settings.
- Streams may appear and go while running (a monitor turned on, a USB arm unplugged). Nothing assumes text, a fixed step, a fixed number of channels, or one answer per request.

### Roles

- **connection**: registers [devices](devices.md). A sense gives only, a hand takes only.
- **brain**: takes observations and gives actions.
- **checker**: answers allow, deny or ask for an action on a [route](core.md#routes-and-checkers) it was put in. The Plugin contract has its messages. No release runs one yet: the core refuses a spec that names one.

Any plugin may be given the right to `halt` or `cancel`. That is the reflex path: a voice plugin that hears "stop", a sensor that sees a collision. It passes neither brain nor checkers, because it can only take away. Built is `halt`, which the spec allows with `may_halt`. The contract has no message yet for a `cancel` of what another plugin sent.

The limits a device declares are under [devices](devices.md#limits-a-device-declares).

### Launcher

The launcher is a process of its own beside the core, in no box.

- On a PC: the core starts every plugin through it, in the [PC sandbox](computers.md#the-pcs-own-sandbox), with its own files, no network, and a gateway socket of its own if its spec lists hosts. The PC sandbox connection asks it to open a box with the files the spec names.
- Its box holds only what the launcher put there ([boxes](boxes.md#what-a-plugins-box-holds)); for the MICA connection that includes MICA's socket.
- In a cluster: the host makes the Pod from the spec, each plugin a container of its own, started through a [wrapper](boxes.md#plugin-containers-in-a-cluster), and the launcher hands it the plugin's [sockets to the core](#how-a-body-is-started). A changed set of plugins is a new Pod.
- On a PC it also starts the body's own [sluice](boxes.md#which-sluice-serves-which-boxes) and alone writes its table.
- It refuses a brain that holds a model API's key on a machine where a device can [act outside a box](boxes.md#the-key-of-a-model-api). It checks when a body starts and when a device is added.

A plugin sees no other plugin's files, memory or state.

What the core and the launcher say to each other is a protobuf contract of its own, over a Unix socket. It is internal: both ends are in this repository and are released together, so it carries no promise to others. It has these parts:

| Call or event | From | Meaning |
|---|---|---|
| start a plugin | core | which program by digest, its files, its door, its limits. The core's sockets, the settings and a model API's key reach the plugin as inherited descriptors |
| end a plugin | core | a request to stop, then `SIGKILL` to all its processes after the time the call gives, which the launcher logs with the plugin's name |
| ended | launcher | which plugin, with its exit status or signal, or that its box was lost |
| open a box | PC sandbox connection | a box for one command under a name, the repeat key and sending number, with files the spec names. A name is opened once; a second time is refused as "exists", until the box is forgotten |
| erase boxes | PC sandbox connection | by the beginning of their names, which all commands of one [conversation](core.md#forgetting-a-conversation) share: end what runs, delete what is kept, and open no box under such a name from then on |
| signal, look at, forget a box | PC sandbox connection | by its name: signal its processes, with a word on why that is kept, so that a cancelled command is still known as such after a restart; running, ended with its exit status, not started, or unknown; delete what is kept of it |
| may this unit be here | core | asked before a registration is answered, with where the unit acts, and again for every unit after each connection to the launcher; the launcher refuses one that acts on the machine outside a box beside a brain with a key. With its yes to such a unit goes a [lock](#the-launcher-on-linux), as an open file |
| what is this unit | PC sandbox connection | the folder, its [identity](devices.md#registration), where the outputs are, and each folder the boxes hold with whether they may change it |
| list | core, PC sandbox connection | what runs, asked for after a restart of either side. The core also asks every 5 s, to see that the launcher answers |

- **The core decides, the launcher does.** The core notices that a plugin hangs, by its heartbeat, and asks for its end; it also decides when to start it again: at once after one that had run for a minute, that the spec changed, or whose session the core ended itself for a forgetting or new kinds, and also after a first quick end; one that keeps ending soon waits 1 s, then twice as long each time, up to a minute. The launcher kills and reports.
- **A launcher that hangs is seen by the core and started again by whoever started it.** After 15 s without an answer the core says so in the [status](body-contract.md). The caller that started both ends the launcher and starts it again. What runs goes on meanwhile.
- **The name of a box is on the disk before anything of the box is started**, and its exit status before it is told. The command starts only behind the [start mark](computers.md#commands-and-files-in-v010).
- So a launcher that died at any moment and is asked for a name finds out like the MICA connection: it takes the name if it is not there, and the mark if it is free, and then answers "not started", which is final. If the supervisor has the mark, the answer is "running", the end, or "unknown". It never opens a box again whose name it knows.
- A cancel or a halt that comes before the start mark takes the mark in the same way, so the command never starts after it.
- In a cluster the launcher runs in the body's Pod, and the [wrapper](boxes.md#plugin-containers-in-a-cluster) in each plugin container starts and kills the plugin when the launcher says so. The calls are the same, without those for a box.
- **A program's digest is empty or a SHA-256, and the core takes both.** On a PC the launcher refuses to start a program without one, or whose file has another. In a cluster it is left empty, since the image is named by digest, and the [wrapper](boxes.md#plugin-containers-in-a-cluster) looks at the file only against a digest that is there.

### The launcher on Linux

- **A box is one bubblewrap** with namespaces of its own for users, processes, network, IPC, names and control groups, no rights, no new user namespaces, and a root that is read-only once it is built. Landlock is not used on a PC: the mounts and the network namespace leave nothing for it to close.
- **What the namespaces leave open is closed by seccomp**, for the supervisor too: the kernel's keyrings, since that of a user belongs to all processes of that user; sockets of any family but Unix, IPv4, IPv6 and netlink, since not every family is kept apart by a network namespace; `io_uring`, which makes sockets past that rule; the limits of another process, since a program could take from its supervisor what it needs to tell the end; and the system calls of 32-bit programs, which so do not run in a box.
- **The supervisor is the first process of the box**, and the program its child. So no signal from inside stops or ends it, all processes of the box end with it, and a plugin or a command that is stopped can still be ended. It keeps its memory and its descriptors from the program, though both run as one user. When it is killed from outside, the end of the command is "unknown".
- **A box outlives the launcher.** Its folder below `<body folder>/launcher/` holds the start mark, the end and two pipes, by which the next launcher follows and signals it. The room for the mark and the end is taken before the start, so a full disk does not keep an end from being written.
- **A command ends when its first process does.** What it left in the background is ended with the box.
- **No box changes a program that runs outside the boxes.** A folder that a box may write in holds neither the launcher's program nor that of the core, of the command line that started it, or of what the launcher starts outside a box; nor does it hold a link on the way from the name by which one was started. The core is the process at the other end of its socket, the command line the parent when `--parent-fd` is given. When the program or the name of one of them is not known, no box gets a folder of the machine to write in. The programs of the other bodies count too, for as long as the folder of their body is there, whether it runs or not. The other way round, a launcher does not start, and a core is not served, when a box of another body that runs could change its program.
- **bubblewrap, `systemd-run` and `busctl` are not looked for in `PATH`**, which may name a folder that a box writes in, but once, at the start, in `/usr/bin`, `/bin` and `/usr/local/bin`. Who has one elsewhere gives its absolute path with `--bwrap`, `--systemd-run` or `--busctl`. `adam run` takes `--bwrap` too, and names the bubblewrap that came with it where [the package has one](release.md#what-a-release-holds).
- **No box says what another one gets.** A start is refused when a folder or a socket that a box gets lies in a folder in which one may write, or is reached by a link in it: whoever writes there could put a link at its place. It is refused in the other direction too, when the folder to write in is the later one. All bodies on the machine count, with their plugins and the boxes of their commands. What a start was given counts until the plugin and the last command that it opened have ended, also when the plugin was started with another spec since or no launcher runs. Two boxes may have the same folder.
- **A link that a box may have left leads nowhere.** The folders that boxes could write in are kept in a list, and a name in a spec that passes a link in one of them is refused also when nothing runs there any more. So is one that passes a link in the folder of the bodies. The person then names the place itself. A name that passes no such link is taken.
- **What was looked at is what is mounted.** The launcher opens a folder, looks at the open folder, and mounts that. At the end of the look the name still has to lead to it. Each command opens its folders again and does not start when a name leads to another place than when the connection was started; the connection is then to be started again. A folder that a person made anew at the same place is taken.
- **A forgotten command leaves one small entry for 7 days:** its name, which is refused for that long, and what a late question is answered from. Its folder and an empty output go at once, and other output while all that is kept of it stays under 1 GiB, the oldest first. `adam run --keep-for <seconds>` changes the 7 days, for the key of a host's call too; it is there for the [long run](failure.md#the-long-run).
- **At most 64 commands run at the same time**, and no new one starts from 2 GiB of output of commands that are not forgotten on. What runs goes on. `--max-boxes` and `--max-output` change both. The answer is that the box was not opened, and why.
- **Weights** come from the user's systemd: every box is a scope in `adam.slice` with the weight its spec names, 100 without one, and the core gets 1000 when it connects, unless it is a service, which keeps the weight of its unit. A box has at most 4096 processes and threads. With a memory limit, `/tmp` holds at most half of it and `/dev/shm` a quarter, and the kernel ends the programs before the supervisor. When it ends the supervisor too, the launcher sees that from the count of the control group and tells the end as signal 9; when no launcher ran then, the end is "unknown". Without a systemd of the user there are no weights and no limit on processes, and a box with a memory limit is refused.
- **The body's sluice** is the program `sluice` that lies beside the launcher's. Without one, a box that names hosts does not start. Nor does it with a release older than `v0.1.0-dev.11`, the first with what the launcher needs: the reason names both. sluice says its release only when it runs, so this is seen with the first door. Whether the file is the right one is for the installer to check, not for the launcher.
  - It runs in no box while a box has a door, and is started with the first. Its keys, state, sockets and log are in `<body folder>/sluice/`. The box gets the folder with its own socket and nothing else of it, so that it finds the socket of a sluice that was started anew.
  - It outlives the launcher as the boxes do, so a command keeps its connections. When the connection plugin has ended and only its commands run, the next launcher gives them no door. The next launcher takes it up when it is of the release that the launcher was built for, and starts its own in its place otherwise. It ends with the launcher when nothing runs.
  - The launcher looks at it every 3 s and starts it again when it has ended or does not answer. One that hangs is replaced within about 15 s, since it gets 10 s to end by itself. When it does not stay, the wait before each further start doubles, up to a minute. The launcher's log says each time how it ended and what it said last.
  - Values of secrets are sealed to its key before they are handed to it, and are on no disk.
  - A host may be at a private address only when the spec lists it in `private_hosts` too, named in full. sluice leads to none of the machine's own addresses, loopback included.
- **Bodies on one machine** see each other's keys, units, folders and programs by files and locks in `.machine/` in the folder that holds the bodies. The supervisor of a brain with a key holds a lock for as long as the brain lives, also while no launcher runs, and that of every box one on what its start was given. Bodies in different folders do not see each other.
- **The core holds the lock of a unit that acts outside a box**, for as long as the unit is registered, whether or not a launcher runs. No brain with a key starts on the machine while one is held.
  - The launcher takes the lock for its answer, hands it to the core and keeps no copy. No other process gets it.
  - A unit is registered only with its lock: a yes that comes with none, or with more than one, is a refusal, and a lock that comes for a unit that is not wanted any more is given up. A later answer about a unit brings a new lock, which takes the place of the one before.
  - The core gives the lock up once the numbers of the unit are dead. When the core ends, however it does, its locks end with it, and the next core registers no unit before the launcher has answered for it. When a brain with a key has started meanwhile, the unit is refused.
  - The lock says nothing of what such a unit has started and left running. Once the lock is given up, a brain with a key can start by itself [beside that](boxes.md#the-key-of-a-model-api).
- Of a value that comes by `--key`, one newline at its end is dropped.

### The launcher in a cluster

`adam-launcher --wrappers <folder>` makes no box. It listens at `<folder>/<plugin>/launcher.sock` for the wrapper of each plugin container and passes the core's calls on. Each `<folder>/<plugin>` is a volume that only that container has beside the launcher's. `packaging/deploy/` holds an example of such a Pod.

- **The wrapper is the first process of its container** and refuses to be another, so a Pod does not share one namespace of processes. The plugin is its child, and what a plugin leaves ends with it. No container runs as root.
- **The Pod has a user namespace of its own, and each plugin container a user of its own in it**, so that [its processes are counted for it alone](boxes.md#plugin-containers-in-a-cluster). All containers of the Pod have one group, to which the launcher opens the socket and the token of each wrapper. The volume that holds them is still mounted in that one container and the launcher's only.
- **A plugin gets what one on a PC gets**: the same descriptors, variables and endpoints, and a `/tmp` that is emptied before each start. Whoever makes the Pod mounts a folder of the spec at its `target`, a socket of the spec at `/run/adam/sockets/<name>`, and a volume to write in at `/tmp`. The wrapper refuses a start when one is missing. The spec's limits on memory and the processor are those of the container.
- **A container has no mount that nobody named.** The wrapper refuses a start where it has one, and says at which places. These are named:
  - a folder of the spec, at its `target`, with what is mounted in it, and what is mounted in `/run/adam/sockets`
  - a mount that holds the plugin's program, the wrapper's own, or a file that the wrapper's options name: the launcher's socket, the gateway's, the CA and the keys
  - `/tmp`
  - what a cluster mounts by itself, as containerd, CRI-O and Docker were seen to do: `/proc` and `/sys` with all that is in them, the usual devices in `/dev`, the files in `/etc` for hosts, name, resolver, users and groups, the token of the Pod's account, and the file by which CRI-O marks a container
- **What a container has and its plugin does not get**: the file of the key and the folder of the launcher's socket. The wrapper refuses a start in which a folder of the spec holds one of them. [Boxes](boxes.md#plugin-containers-in-a-cluster) says how a plugin is kept in.
- **A plugin outlives the launcher.** The wrapper connects again and says what runs, or how it ended in the meantime. The other way round, a plugin whose wrapper is away for 10 s, or comes back without it, is lost.
- **The launcher speaks with the wrapper alone.** The plugin runs as the user of its wrapper, and Landlock of Linux 6.12 does not keep it from connecting to a socket by its path. It does keep it from opening a file. So each start of the launcher writes a new random token beside the socket, before it listens, and a connection counts for nothing until it said it. Until then the launcher takes a message of 4 KiB at most and waits 10 s for it. It answers a connection that said the token, and closes the others.
- **A wrapper that gets no answer ends its plugin.** While no launcher is there, the plugin goes on: there is no socket or no token, or nobody listens. When a launcher is there and does not answer the wrapper for 30 s, or the wrapper may not open the socket or the token, something stands between the two. The wrapper then ends the plugin and itself, and the container starts anew. So a plugin that the core ended does not run on.
- A box of commands is refused, and so is a unit that acts on the node outside a box.

### How a body is started

The body has one folder on its machine, and [no box holds it](#the-bodys-folder).

| Program | Started by | Told on its command line |
|---|---|---|
| `adam-launcher` | the command line on a PC, the container in a cluster | `--dir <body folder>`; on a PC [`--parent-fd <number>`](#how-a-body-is-started); `--key <name>=<descriptor>` for each brain's key and each [secret](boxes.md#a-secret-that-is-used-and-not-held) the spec names, an open file it inherits and reads once; in a cluster `--wrappers <folder>` in place of the keys, a folder that holds [one for each plugin](#the-launcher-in-a-cluster) |
| `adam-core` | the same | `--dir <body folder>`; on a PC `--parent-fd <number>`; for callers over a network `--listen <address>`, `--tls-cert`, `--tls-key`, `--client-ca` and `--grants`, each a file |
| `adam-wrapper` | each plugin container | `--plugin <name>`, `--socket <path>`, `--key <name>=<path>` where its plugin has one, `--gateway <path>`, the gateway's socket, where its box names hosts and only there, and `--ca <path>` where its box has a secret |
| a plugin | the launcher, or the wrapper when the launcher says so | what the spec says |

- `<body folder>/launcher.sock` is the launcher's, `<body folder>/body.sock` is the core's for its callers, `<body folder>/core/` holds what the core keeps and `<body folder>/launcher/` what the launcher keeps. Either may start first, and each is started again when it ends.
- **What a plugin inherits**: the main and the halt socket, already connected; an open file with its settings; and an open file with a model API's key, which is empty for a plugin without one. The numbers of the descriptors are in `contract/proto/adam/plugin/v1beta1/start.proto`. A plugin always gets all four, and one that misses any does not start: at a free number a program can find a file that its own runtime opened, and would take that for the key. In a cluster the launcher hands the two sockets to the wrapper, so a plugin sees no difference.
- **What it finds by a path** in its box: its gateway socket, the launcher's for the PC sandbox connection, and the sockets its spec names. It connects to these many times, and again after the other side was started anew, which a descriptor cannot do. A socket that the other side made anew is another file, which a box that runs cannot get. So when there is a new socket at the place of one that the spec names, the launcher ends the plugin, and the core starts it again with the new one. A socket that is only gone ends nothing.
- **To stop a body** and go on later, whoever started it sends `SIGTERM` to the core, which ends the plugins, and then to the launcher. A command that runs goes on, and its end is there at the next start. Who wants it stopped cancels or halts first. A cluster tells all containers of a Pod to stop at once, so there the launcher and the wrappers wait up to 15 s for the core to end the plugins.
- **The core and the launcher see for themselves that the command line is gone.** The command line keeps a pipe, holds its writing end, which no program it starts gets, and tells both `--parent-fd <number>`, the reading end, which they inherit. A read that returns the end of the file means that the parent has ended, and the program ends as on `SIGTERM`. Both see it at the same moment, so the order of a stop does not hold then. A program that is not told the flag watches no parent, as under another supervisor. On Linux the command line also has the kernel send both `SIGTERM` when it dies.
- **The core leaves itself dumpable.** The launcher reads `/proc/<pid>/exe` of the core to refuse a writable folder that holds the core's program. It cannot read that of a core that turned dumping off, and then gives no writable folder at all.
- A plugin whose main socket closes ends. So a core that starts again finds no old plugin that still works; it ends what is left and starts them anew.

### The body's folder

- On a person's PC it is `$XDG_STATE_HOME/adam/<name of the body>/`, `~/.local/state/adam/<name of the body>/` where that is not set, on Linux and macOS alike. In a cluster it is on a volume of the Pod. The command line makes it with the rights 0700, and the sockets in it have 0600. The path of a Unix socket has at most 103 bytes, so the command line refuses a folder whose sockets would be longer.
- **Only `adam run` makes one.** The core and the launcher refuse a `--dir` that is not there, so that a mistyped one is no new body.
- **The folder above it holds the folders of all bodies and nothing of a person's.** What the bodies of a PC should ever share is in it under a name that begins with `.`, which no body's name does. sluice's folder is not shared: it is in the body's folder.
- **No folder or socket of a spec may be that folder, be in it or hold it.** A command that reaches `body.sock` runs as the same user and so has every right on the body, and a socket can be connected to in a folder that is read-only. So a person cannot give an agent their whole home folder, whose shell and autostart files would run outside every box at the next login anyway. A command line that is started there says why it refuses, and offers a folder below it or the agent's own.
- **The launcher is the wall**: at each start of a plugin it resolves all links, refuses the plugin when the rule is broken, and mounts what it resolved. It opens the resolved place once and mounts that open folder, not its name again, since a command that may write in a folder above could put a link there in between. The core refuses the same in `Configure`, so that a person hears of it at once. The core's look is a help and not the wall, since a link can change after it.
- What the launcher itself makes for the agent is the one exception: the folder that an empty `source` stands for, the agent's home, and the outputs of commands.

- **The command line keeps for itself `cli.sock` and `cli/`** in the body's folder. `adam stop` connects to `cli.sock`. `cli/run.lock` is locked as long as an `adam run` holds the body, and `cli/cursor` is the number of the last event `adam events` showed.
- **A core or a launcher may outlive its `adam run`.** `adam run` refuses a body whose `body.sock` or `launcher.sock` accepts a connection and says why, so that no second pair is started. `adam status`, `say`, `halt`, `resume` and `forget` call a core that answers, whether an `adam run` holds the body or not.

### What a process is started with

**The environment of every box starts empty.** Nothing of the launcher's, the command line's or the person's shell is passed on, since a key in it would reach a command and, by its output, a model. The launcher sets these variables and no other:

| Name | Value | In the box of |
|---|---|---|
| `PATH` | `/usr/local/bin:/usr/bin:/bin` | plugin, command |
| `HOME` | `/tmp` for a plugin; `/home/agent` for a command | plugin, command |
| `USER`, `LOGNAME` | `agent` | plugin, command |
| `SHELL` | `/bin/sh` | command |
| `TERM` | `dumb` | command |
| `LANG` | `C.UTF-8` | plugin, command |
| `TMPDIR` | `/tmp` | plugin, command |
| `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and the same in small letters | `http://127.0.0.1:3128` | command, where its box names hosts |
| `NO_PROXY`, `no_proxy` | `localhost,127.0.0.1,::1` | command, where its box names hosts |
| `SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE`, `CURL_CA_BUNDLE`, `GIT_SSL_CAINFO`, `NODE_EXTRA_CA_CERTS` | `/run/adam/ca.pem`, in a cluster the path of `--ca` | plugin, command, where its box has a [secret](boxes.md#a-secret-that-is-used-and-not-held) |
| `ADAM_SECRET_<NAME>` | the secret's placeholder; the name in capitals, `_` for `-` | command, where its box has a secret |

- An action's own `environment` is added last and wins.
- `/home/agent` is a folder the launcher makes for the agent in the body's folder. It is the same in every command box and stays, so tools keep their settings and caches. `/tmp` is empty at the start of each box and goes with it.
- Few programs speak to a proxy over a Unix socket. So in a command box with hosts the supervisor listens on port 3128 of the box's own loopback and passes each connection on to the gateway's socket. A plugin uses the socket itself, by its endpoint `gateway`.
- The wrapper in a cluster does the same for its plugin. The commands of a MICA computer get that computer's environment, which is MICA's.
- **Core dumps are off**: the launcher and the wrapper start every process with the limit on their size at 0. A test of the brain shows that a crash leaves no key.

**Open descriptors.** A plugin inherits [those named for it](#how-a-body-is-started) and nothing else. A command inherits 0, 1 and 2 only: `/dev/null`, and the output for both others. The supervisor in a box also has the descriptors of its own box: the folder of its marks, its instructions and its way to the launcher. No program in the box gets them. They are closed before it starts, and it cannot take them from the supervisor, which runs as the same user: no process of the box may read or trace the supervisor. So a command cannot make up its own start or end, and when it brings the supervisor down, its end is "unknown". The launcher and the wrapper open everything else so that it closes when a program is started. So neither the descriptor of a key or a secret nor a socket of the launcher reaches a command.

**Logs.** A plugin's standard output and standard error go to `<body folder>/logs/<plugin>.log`, which the launcher opens for appending. Who starts the core and the launcher sends theirs to `core.log` and `launcher.log` beside it. When a file has passed 16 MiB, whoever opened it copies it to the same name with `.1` in place of the one before, and empties it. It looks every 5 s. So a program's logs take 32 MiB and what it writes in 5 s; lines written during the copy may be lost. In a cluster the output is the container's, and the cluster keeps it. A line that a log cannot take, as on a full disk, is lost, and nothing ends for it.

### Brains

- Exactly one brain holds each device at a time. The host above the body may give a device to another [by the spec](#seats). Reading a device that another brain holds, and asking that brain for something, come with [the Link contract](link.md#who-holds-a-device).
- An action that the kind marks as needing no hold, such as `recall` or reading a file, a watching brain may send too.
- A brain that calls a model API holds [that API's key](boxes.md#the-key-of-a-model-api), and so has no tool of its own that runs commands or reads files.
- Give a brain's door model hosts only. Any other host in it is a hand that no checker sees.
- A brain's working state is opaque. One record or snapshot of it has at most 256 MiB, and the core ends a brain that writes more. The core [stores it](core.md#inputs-and-the-brains-state) and gives it back.
- How two brains work is in documents of their own: the one for [LLM APIs](brain.md) and the one for [APIs that hear and speak](voice.md).
- A brain that says nothing is normal, and the body never waits for it.
- A brain outside the computer has no hands but the ones it is given through the core.

### Seats

A body has seats, as it has senses. Each is a part that a brain plays, such as `fast` for live sound and `deep` for thought and tools.

- **The spec names the seats and says which brain has each.** One brain may have both, or two brains one each. A [route](core.md#routes-and-checkers) leads to a seat or to a brain by its name. The core knows no seat by its name, and a brain is not told its seat: it sees the devices that it is given.
- A brain says which kinds and versions it can use. A device of its seat that it cannot use is not given to it, and nobody else gets it.
- **What is particular to one model stays in that brain's plugin.** The contract is not cut down to what all models share: one that hears and speaks at once has a `microphone` and a `speaker`, and one that works in turns has `host.text`.

**A changed spec that gives a seat to another brain is a hand over.** The connections of the seat go on running, and those that a [host attached](body-contract.md#attaching-a-device) stay attached.

| | Rule |
|---|---|
| Stop | The devices keep their numbers and get a new epoch. The connection is told on its halt socket. Every [output that flows](core.md#an-output-that-flows) is cut off, also one whose last piece has come, and the brain before hears its position. What has not started does not start |
| Go on | The other brain sees the devices at once, and after them the last value of their state streams. They are reachable for it when the connection has said that they stopped. A device whose output it could not confirm to have stopped is reachable when that output has ended |
| What runs | A command goes on, as after the death of a brain. Its output and its end go to the brain that sent it, and that one may cancel it |

- A connection of which more changed than the brain starts again, as before.
- The texts of the host, `host.text`, go over with their route. Inputs that the brain before has kept stay with it.

### Engines that act by themselves

- Claude Code and Codex have their own hands. They run inside the computer behind a brain plugin that declares `acts-alone`.
- Their commands pass no route of the core, so no checker either, and what they did arrives as a report. This is weaker: a page that captures such a computer can use its model route.
- They run commands where they are, so an API key for the model is never put into that computer. Whether they stay among the cluster bots is [open](order.md#open-questions).
- So an engine gets a computer of the kind [engine inside](computers.md#two-kinds-of-computer), shared with no other brain.
- Its permission question becomes an `ask`, but the answer is advice to the engine and not a wall. What really holds is that the gateway behind its [door](boxes.md) has no write token for the place (a push, say) until a person said yes.
- That [yes is the door's](boxes.md#a-yes-for-a-write-token), not the approval checker's, so it is needed although no approval checker stands by default.
- A subscription login is made by the person themselves where the engine runs, on their own PC or inside the computer. Nothing of Adam or MICA stores, copies or relays it.
- On a PC without MICA, Claude Code runs in Adam's OS sandbox, which is then of the kind engine inside.
- Every other brain runs outside the computer and has no hands but the ones the core gives it.

### Memory

Long-term memory belongs to the body, not to a brain. It is a device of the kind `memory`, with `remember` and `recall`, so a brain can be replaced and the memory stays. An entry carries the [taint mark](core.md#what-stays-in-the-core-on-every-route) of the brain that wrote it.

### Languages

The rule: what every event passes, and a connection that itself handles a stream of frames, sound or timed targets, is in Rust. What waits on the network, or starts processes and passes their text on, is in Go.

| Part | Language | Why |
|---|---|---|
| Adam core | Rust | every event passes it; no garbage collector, so its worst case is ours to control |
| MICA connection; later the browser connection and any that carries frames or sound; the simulated arm and the fake sound devices | Rust | on the path of every frame, sample or target |
| Rules checker | Rust | on the path of every checked action |
| Brain plugins for LLM APIs, realtime APIs, Claude Code and Codex; the tool server connection; MCP and A2A edges | Go | they wait on the network, and libraries exist in Go |
| Launcher, PC sandbox, approval checker, command line | Go | they start processes, pass text on or ask a person, and garam's PC sandbox to start from is in Go |
| Plugin SDKs | Rust and Go; Python later | each has its own small transport and receiver's check, and one file of cases (`sdk/go/receive/testdata/cases.json`) holds the checks to the same decisions. A Go binding to the Rust code would make every Go plugin need a Rust build and a C linker, for a frame reader and a check. Python because control and speech models live there |

MICA's languages are in [its document](https://github.com/garamsh/mica/blob/dev/docs/architecture/target.md).

**A part in Rust is written with the SDK's own types, and names no message of the contracts**, so that a change of them is made in the SDK and not in each part. [`sdk/rust`](../../sdk/rust) gives it:

- **One link to the core.** Two Unix sockets are one thing behind it and a channel inside one program another. A part's library takes the link and its settings as values; only its thin program reads what the process inherited.
- **What a part gives and what it uses**, each with types of its own: units and devices with the part's own numbers, actions and their ends, observations, inputs, writes of state and halts. A part names what it does and does not name a role.
- **One answer that an action did not start**, with why, apart from the end of one that had started. Only after that answer may the same be sent again without a risk of doing it twice: a stopped end and one that nobody can tell do not say it.
- **What is not a part's to read is closed**: the name of an action, what a decision was made from, and a time within one session.
- **The messages of the kind `command`.** Those of `files`, `tools` and `text` are not yet types of the SDK, and neither are a checker's.

Where the present contract cannot carry what a part says, the SDK refuses it and sends nothing, and does not drop it. Of the words for a use of a kind the present contract carries the kind alone; which part holds a device is the spec's to say.

An [example part](../../sdk/rust/tests/example/part.rs) is written with that alone, and so is the connection to a MICA computer in [`parts/mica`](../../parts/mica), which will take the place of `adam-mica`. `adam-mica`, in [`old/mica`](../../old/mica), and `adam-arm` are still written with the session of [`old/sdk`](../../old/sdk), which is below it and hands the contract's messages through.

## Rationale

- [ADR 0001](adr/0001-one-body-is-one-process-with-a-core-in-rust.md): languages.
- [ADR 0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md): process and transport.
- [ADR 0003](adr/0003-one-brain-holds-a-device.md): holding, rights and limits.
- [ADR 0023](adr/0023-a-route-leads-to-a-seat-and-the-spec-hands-it-to-another-brain.md): seats, and how the spec hands them over.
- [ADR 0005](adr/0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md): checkers.
- The launcher confines each plugin because, trusted only for being started by the body, one plugin could read another's state or use its model route.
- [ADR 0007](adr/0007-an-engine-that-acts-by-itself-runs-behind-a-brain-plugin-outside-every-route.md): engines that act by themselves.
- [ADR 0009](adr/0009-long-term-memory-is-a-device-of-the-body.md): memory.
- [ADR 0015](adr/0015-a-brain-that-calls-a-model-api-holds-its-key.md): the key of a model API.

## Open questions

- How long Claude Code itself lets a permission question wait was not checked. The brain plugin of [step 10](order.md#the-steps) has to find out.
