# Boxes

Governs the boxes a body closes, the door to the network in each, where keys are, and what is not in a box.

This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The boxes of a PC are built for Linux ([how](plugins.md#the-launcher-on-linux)), with the body's sluice behind their door, and so is the wrapper of [plugin containers in a cluster](#plugin-containers-in-a-cluster); nothing else described here is built.

## Current decisions

### Boxes and their door

A **box** is something we close: nothing in it reaches a network except through its sluice. sluice is a part of MICA and of Adam, kept in a repository of its own: allowed hosts, records, and [keys](#keys) put in outside the box where no brain holds them. It does not see commands or clicks. The person who uses a box sees one product with a door, not a gateway to install.

| Box | What runs in it | How it is closed | Its door |
|---|---|---|---|
| MICA computer | the computer's programs, and an engine of the kind [engine inside](computers.md#two-kinds-of-computer) | the VM; the node sends its traffic to the gateway and drops the rest | MICA's sluice |
| OS sandbox on a PC | one plugin (a brain, a connection), or the commands of the PC sandbox | bubblewrap on Linux, [not built](computers.md#macos) on macOS: no network, one gateway socket at most | the sluice of its body |
| Plugin container in a cluster | one plugin | a container with no added rights in the body's Pod, started through our [wrapper](#plugin-containers-in-a-cluster); the wrapper lets it make no IP socket, and the Pod's network policy lets the Pod reach nothing | the node's sluice, through a Unix socket mounted only in that container |

- A brain plugin for an LLM API calls its model from its own box, with a [key it holds](#the-key-of-a-model-api), and the door lets it reach that API's hosts only. The core has no door and needs none.

### Plugin containers in a cluster

- The containers of one Pod share a network, so the network policy alone cannot tell plugins apart.
- Every plugin container starts through a small wrapper of ours. Without added rights it forbids IP sockets (seccomp) and abstract Unix sockets outside the container's own box (Landlock scoping, Linux 6.12 or later), then runs the plugin.
  - **seccomp** lets a plugin make Unix sockets and no others, and no new namespaces, whatever the node's runtime refuses. It also closes [what it closes on a PC](plugins.md#the-launcher-on-linux), and the shared memory, semaphores and message queues of System V and the message queues of POSIX, which the containers of a Pod share.
  - **Landlock** lets it read the image's `/usr`, `/bin`, `/sbin`, `/lib*` and `/etc`, its own program, `/proc` and the CA of its gateway, use `/tmp` and the folders of its spec, and nothing else. `/dev/shm`, which the containers of a Pod share, is closed. It reaches abstract sockets and signals only processes of its own.
  - Landlock keeps a plugin from the content of files and from changing a folder, and not from the mode and the times of a file that its user owns. So a folder that the plugin only reads has to be mounted read-only, and so has the folder of the launcher's socket. The wrapper refuses a start where one is not.
  - On a node without all of this the plugin does not start, and the reason says what is missing.
- **A container holds no way that the spec does not give.** The wrapper refuses a start where the spec names no host and the container has a gateway, and where `/run/adam/sockets` holds a socket that the spec does not name. It also refuses one where something is mounted in `/tmp`, which it empties before each start. Nor does it start a plugin whose container has [a mount that nobody named](plugins.md#the-launcher-in-a-cluster).
- A plugin sees the names of the sockets in the Pod's network in `/proc/net/unix`, and in `/proc/1/cmdline` where the file of its key is. It sees no content of either.
- **A plugin has 4096 processes and threads at most**, as on a PC. The wrapper sets that limit (`RLIMIT_NPROC`) before it starts the plugin, which cannot raise it. The kernel counts what one user runs in one user namespace, so the Pod has one of its own (`hostUsers: false`) and each plugin container a user that no other container of the Pod has. Two that share a user share one count, and each can leave the other no process. The wrapper sees no other container and cannot refuse that.
  - Where the runtime gives the container a lower limit, that one stays.
  - In a Pod without a user namespace of its own the wrapper sets no limit and says so in its log. The count would be that of the node, and another Pod with the same user could leave the plugin no process. The node's limit for the whole Pod (`podPidsLimit`) is then the only one, and one plugin that forks without end can leave the others of its Pod no process.
  - Where the node itself runs in a user namespace (rootless), `hostUsers: false` always stays. The wrapper cannot tell the node's namespace from one of the Pod there, so without that line it would set the limit on a count that other Pods share.
- The size of `/tmp`, the number of processes of the whole Pod and what a node does with a Pod over its limits come from the Pod and the node, and the wrapper sets none. `packaging/deploy/pod.yaml` says which it can name.
- All that a plugin needs goes through its mounted sockets. The launcher holds the Pod's identity and gives each plugin container its own socket, on a volume that no other container mounts. What a plugin may reach is decided by its socket, and the network leads to no gateway: the Pod's network policy opens nothing. That policy holds only where the cluster's network enforces it, and for the core and the launcher it is the only wall.
- A plugin that needs an IP network inside its own box cannot run in a cluster in v0.1.0.
- The node's side provides the gateway's socket, and the wrapper is told where it is. A box that names hosts does not start without one, and one that names none does not start with one.
- `make test-cluster` tries in one Pod that a plugin reaches nothing of another. A second plugin looks for the first one's gateway, sockets, files, key and processes at the places where the first has them. The first reaches them there itself, but for the file of its key. The second container has a user of its own, and nothing of the first is mounted in it. An earlier form of the test passed at `4fdd7300da2ba4801c026a82f390c825240673ea` in a cluster that is in use, and CI runs it in a small one of its own. So isolation between plugins is claimed for a cluster too, for a Pod as that of `packaging/deploy/pod.yaml`. The test needs a namespace that lets a Pod have a `hostPath`, since the gateway's folder is one there too.

### What a plugin's box holds

Every box has the machine's programs and libraries, read-only: `/usr` with `/bin`, `/sbin` and `/lib*`, and of `/etc` only what programs need to start, with a `passwd` of its own that names one user, `agent`. The file of the program that the launcher starts in it is there too, read-only and at its own path, since what came with Adam need not be below `/usr`, and its supervisor is at `/run/adam/supervisor`. It has a `/proc` of its own processes, a small `/dev`, and an empty `/tmp`.

The spec puts a folder nowhere that a box has something else: not at, over or below these places, the program, or the folder of the bodies. It gives no folder to write in that holds [a program that runs in no box](plugins.md#the-launcher-on-linux).

Beside that, a plugin's box holds only what the launcher put there: the core's sockets, at most one gateway socket, and the local endpoints its spec names, such as MICA's socket for the MICA connection. An endpoint is a Unix socket: a spec cannot name a device file, such as a serial port, a USB device or a graphics card. A program that needs one runs outside every box and [attaches its devices as a host does](body-contract.md#attaching-a-device), or serves a socket that the spec names. The box of a brain that calls a model API also holds [that API's key](#the-key-of-a-model-api). There is one more exception: the PC sandbox connection's box also holds the [launcher](plugins.md#launcher)'s socket, and the launcher opens only boxes and files that the spec names. The folders of the commands are in the PC sandbox connection's box too, at the same places, since `files` works on them. The launcher puts MICA's socket into the MICA connection's box. No box holds [the body's folder](plugins.md#the-bodys-folder). A plugin has no network and no path to another plugin, which is claimed for a PC only until the cluster's tests pass.

### Which sluice serves which boxes

- **On a PC each body has a sluice of its own.** The body's launcher starts it, starts it again when it ends, and alone writes its table. The table is always written as a whole, so with two writers one body would delete the boxes of another or have to know its secrets.
- MICA's on a host, and the one of a node, serve all boxes there. Each box has its own socket or VM address, rules, keys and records.
- On a cluster the body's boxes use the node's sluice, which MICA's chart installs. Without MICA, Adam's own chart brings it. The node's side writes its table, never a launcher.
- Adam and MICA on one PC never share one, so their versions, keys and restarts stay independent.

### Keys

No key is in a body, plugin or computer: the box's sluice puts it in. There are three exceptions:

- the [key of a model API](#the-key-of-a-model-api), which its brain plugin holds;
- the [subscription login](computers.md#two-kinds-of-computer);
- a key inside a raw TCP protocol (ADB, SSH, MQTT), which sits in its connection, since a tunnel cannot put it in.

### A secret that is used and not held

The key of a tool server, a token for a MICA computer over a network, or one that a command needs, such as for a Git host. The body's spec names it for a box and never holds its value.

- **In the spec**, beside the hosts of a box: the secret's name, the hosts it is used for, and a placeholder. The process gets the placeholder, which is not secret, and sends it in the value of a header.
- **On a PC the launcher puts it into sluice's table** for that box, sealed. It gets the value under the name from whoever started it, as it gets a brain's key. The value is read once: for a new one the launcher is started again. In a cluster the host that makes the Pod gives it to the node's side, which writes the table, and keeps one that expires fresh there.
- **sluice puts the value in the place of the placeholder** only in a request to one of those hosts, over TLS that it verified, and refuses the request when it goes anywhere else.
- **Not for a host that sends headers back.** sluice puts the value into any header that holds the placeholder and does not change the answer. A host with an address or an error page that shows the headers it got would so show the value to the box. Such a host is not one of the secret's hosts. That a secret can be bound to one header is [sluice#69](https://github.com/garamsh/sluice/issues/69); it makes the gap smaller and does not close it for a host that shows that header.
- **The value stays with the launcher and sluice.** The launcher closes the descriptor when it has read it, and [no process inherits it](plugins.md#what-a-process-is-started-with).
- **TLS.** To do that, sluice opens the TLS of these hosts, with a CA that it makes for each box. The launcher asks sluice for it and puts it into the box at `/run/adam/ca.pem`, together with the machine's roots; [variables](plugins.md#what-a-process-is-started-with) point the usual programs to it. In a cluster the host mounts the file and the wrapper is told where it is. For a host that a secret of its box is for, and only for such a host, a plugin can do without: it sends the gateway an `http://` address in absolute form, and sluice carries it on over TLS.
- **What does not pass.** Such a request is HTTP/1.1, one for each connection, and cannot become a WebSocket. The calls the MICA connection uses in v0.1.0 are plain requests, `exec` with an answer that flows, so they pass. A host whose certificate comes from a CA of its own needs that CA in the roots of the machine sluice runs on.
- A brain's box has none: its one key is [the model API's](#the-key-of-a-model-api).

This was read in sluice's `docs/architecture/egress.md` and `docs/operations/egress-gateway.md` at commit `546f0461c56ad92ab2c2690def6ffda2d0074bed`, and MICA's calls in the [node API v1](https://github.com/garamsh/garam/blob/3b7f69973ab75d25e3218a711921522e03526c31/specs/sandbox-capabilities/node-api.md). With a real sluice of the release in `go.mod` tests have tried that a secret is put in for its host, that the box beside it does not get it, and that a box finds only the placeholder. MICA's calls have not been tried.

### The key of a model API

The process of a brain plugin that calls an LLM API or a realtime API holds that API's key. The brain, the computer and the outputs are apart, so the model has no way to read the inside of its own brain.

- **Only that process holds it.** The key is not in another plugin's box, a child process, a crash dump, text that goes to the model, an error, a record, the journal, or a saved state, a brain's state blob and a checkpoint included.
- The body's spec names the key and never contains it. Whoever starts the process gives it the key: the launcher on a PC, the host that makes the Pod in a cluster. It is given as an open file that only this process inherits, never by an environment variable or on a command line. [Plugins](plugins.md#how-a-body-is-started) says how it gets to the launcher or the wrapper.
- The plugin checks the model before it calls: one that the body's spec does not list is refused without a request.
- That no other plugin reaches the key is claimed for a PC and for [plugin containers in a cluster](#plugin-containers-in-a-cluster).

It is decided and not built that this process [only calls the model](brain.md#two-parts). Then a part with a key uses no device and has no saved state, or its spec is refused, and its box alone has the door to the model's provider: that of the context part has no door and no host.

This rests on nothing the model can ask for reading the brain's process or its files. It cannot be used where that fails:

- when a brain plugin has a tool of its own that runs commands or reads files. Claude Code and Codex are such engines, and [no API key is in their computer](plugins.md#engines-that-act-by-themselves);
- when any device, of this body or another, can act outside a box on the machine the brain runs on: by commands or files, by a screen with a keyboard or pointer, or by a browser. A person's own PC with the brain on it is such a case.

The launcher refuses such a device and a brain with a key on one machine: it checks when a body starts and when a device is added. The device counts for as long as the core has it registered, [also while no launcher runs](plugins.md#the-launcher-on-linux).

What a device outside a box has started and left running does not count: neither the core nor the launcher can see all of it, and neither ends it when the device or the core goes. Its open actions are [asked for](core.md#open-actions-after-a-loss) when the device registers again, and are `uncertain` when it is refused then and stays away too long.

A brain with a key can start by itself, as when the core starts again or the device is gone, and what the device left can then run beside it. This limit is accepted for now. To keep the two apart, a person:

- first stops each body on the machine that has such a brain, or takes the brain out of its spec;
- then ends what the device left there;
- and only then starts the body again, or puts the brain back.

The cluster bots that work by commands move to Adam in [step 5](order.md#the-steps), the others in step 11. The present engines get their key at the gateway, so the way a cluster swaps a model's key in there stays until the last bot on such an engine has moved, and is removed then. sluice's other work stays: allowed hosts, records, the door of the computer, [write tokens](#a-yes-for-a-write-token), and keys that are not a model's.

The host sets a limit on use, garam for the cluster bots, and the brain reports what it used, where the API tells it.

### An organisation's limit on internet access

Where an organisation turns on a limit on internet access, it is held at the computer, on MICA's side, by the computer's door. A brain's door is not a part of that setting: it has model hosts only, always.

While the limit is on, a brain plugin turns on no tool that runs at the model's provider: web search, fetching an address, or an MCP server the provider calls. The provider would open what the computer may not, and the brain's door would see only the model's host. The body's spec says that the limit is on.

### A yes for a write token

The yes is given to the host above the body: garam, or the command line on a PC. The host tells sluice through sluice's own versioned interface, which sluice owns. The body is not on that path. The question shows the place and the right as sluice states them, and the person answers once, at the host.

This yes is the door's, not the [approval checker](core.md#lasting-actions)'s: a write token needs it whether or not the approval checker is on.

### A connection to something outside

A connection to a phone, a robot or a remote computer runs in a box of ours. It has a door for exactly the address its spec names, a private one only if the spec also lists it in `private_hosts`, named in full. Without that mark a name leads to public addresses alone: whoever holds the DNS of a public service could otherwise send the box to a device in the person's own network. sluice carries HTTP, WebSocket and any TCP protocol through a tunnel to that address. UDP and discovery on a local network are not carried in v0.1.0. The launcher hands a USB device in.

### What is not in a box

What is not in a box has no sluice. A phone's or a robot's own network use, and that of a person's own PC outside the sandbox, is not limited, seen or recorded by us. Its own protections are all there is. The documents for users say this where such a device is attached.

### What sluice needs

The work is in [sluice#51](https://github.com/garamsh/sluice/issues/51):

- being built into a product: Adam on a PC, and MICA on one host, start it, write its table of boxes and allowed hosts, seal its keys and restart it;
- one process for many boxes, each with its own Unix socket or VM address, rules, keys and records;
- a plugin of a body as a box of its own, apart from the body's computers; in a cluster each plugin container gets its own socket from the body's launcher, and a call without an identity is refused;
- a connection allowed one named address, a private one only when the table says so of that host, with HTTP, WebSocket and TCP through a tunnel;
- a route to a model that carries a list of models and a spending limit, for a computer with an engine inside; whether a cluster needs it is [open](order.md#open-questions);
- a write token given out only after a person's yes, once and for a short time, told to it by the host through a versioned interface that it owns;
- documents that say what sluice is, and what it does not stop.

And in [sluice#52](https://github.com/garamsh/sluice/issues/52), for the WebSocket of a realtime API. The brain holds the key, so sluice puts none into the handshake and carries the connection as a tunnel. At sluice commit `48a01c7d7e2a4a0e660a4faafdc30a0d0dee250b`, `docs/operations/egress-gateway.md` says that an allowed host no bound secret goes to is a tunnel in which the gateway reads nothing. What is left:

- a test that a realtime session runs through that tunnel in both directions, with the delay it adds measured;
- an open connection closed when the right to its host is taken away.

sluice cannot count use inside a tunnel, so the brain [reports it](#the-key-of-a-model-api).

## Rationale

- [ADR 0012](adr/0012-sluice-is-the-door-of-each-box-we-close.md): the door of each box, the plugin containers of a cluster, one process for each product on a node, and what is not in a box.
- [ADR 0019](adr/0019-on-a-pc-each-body-has-a-sluice-of-its-own.md): on a PC each body has a sluice of its own.
- [ADR 0015](adr/0015-a-brain-that-calls-a-model-api-holds-its-key.md): the brain that calls a model API holds its key, and where that cannot be used.

## Open questions

- Where a person's key rests on a PC before the launcher gives it to the brain, so that no box can read it: [step 2](order.md#the-steps).
- Who stops a brain that is over the limit on use the host set, since sluice sees no use in a tunnel: [step 2](order.md#the-steps).
- How the launcher learns of the devices of another body on its machine: [step 2](order.md#the-steps). For those of its own body, a registration says where the unit acts, the spec can say it too, and the core asks the launcher with the wider of the two before it answers the registration.
- How a brain calls a model API on a machine where a device acts outside a box: before the first such device is attached.
- Whether a brain with a key is refused for what a device outside a box left running: before the first such device is attached. The proposal is a mark on the disk that such a device was there, with which every brain with a key is refused until a person removes the mark. What runs as the same user can remove the mark too.
- How a device that speaks UDP or is found on a local network is reached: settled when the first phone or robot needs it, after v0.1.0.
- The work sluice needs is in [steps 2, 3, 6 and 12](order.md#the-steps).
