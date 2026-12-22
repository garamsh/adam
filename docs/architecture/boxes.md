# Boxes

Governs the boxes a body closes, the door to the network in each, the keys that stay outside them, and what is not in a box.

This is the accepted design for Adam v0.1.0. Nothing described here is built.

## Current decisions

### Boxes and their door

A **box** is something we close: nothing in it reaches a network except through its sluice. sluice is a part of MICA and of Adam, kept in a repository of its own: allowed hosts, keys put in outside the box, and records. It does not see commands or clicks. The person who uses a box sees one product with a door, not a gateway to install.

| Box | What runs in it | How it is closed | Its door |
|---|---|---|---|
| MICA computer | the computer's programs, and an engine of the kind [engine inside](computers.md#two-kinds-of-computer) | the VM; the node sends its traffic to the gateway and drops the rest | MICA's sluice |
| OS sandbox on a PC | one plugin (a brain, a connection), or the commands of the PC sandbox | bubblewrap or Seatbelt: no network, one gateway socket at most | Adam's sluice |
| Plugin container in a cluster | one plugin | a container with no added rights in the body's Pod, started through our [wrapper](#plugin-containers-in-a-cluster); the Pod's network policy lets it reach only the node's gateway, which refuses whoever shows no identity | the node's sluice, through a Unix socket mounted only in that container |

- A brain plugin for an LLM API calls its model from its own box, and the key is put in at that box's door. The core has no door and needs none.

### Plugin containers in a cluster

- The containers of one Pod share a network, so the network policy alone cannot tell plugins apart.
- Every plugin container starts through a small wrapper of ours. Without added rights it forbids IP sockets (seccomp) and abstract Unix sockets outside the container's own box (Landlock scoping, Linux 6.12 or later), then runs the plugin.
- All that a plugin needs goes through its mounted sockets. The launcher holds the Pod's identity and gives each plugin container its own socket, on a volume that no other container mounts. What a plugin may reach is decided by its socket, and one that goes to the gateway by the network instead is refused.
- A plugin that needs an IP network inside its own box cannot run in a cluster in v0.1.0.
- None of this is tested. Until its cluster tests in [step 5](order.md#the-steps) pass ([adam#7](https://github.com/garamsh/adam/issues/7)), isolation between plugins is claimed for a PC only.

### What a plugin's box holds

A plugin's box holds only what the launcher put there: the core's sockets, at most one gateway socket, and the local endpoints its spec names, such as MICA's socket for the MICA connection or a USB device. There is one exception: the PC sandbox connection's box also holds the [launcher](plugins.md#launcher)'s socket, and the launcher opens only boxes and files that the spec names. The launcher puts MICA's socket into the MICA connection's box. A plugin has no network and no path to another plugin, which is claimed for a PC only until the cluster's tests pass.

### One process for each product on a machine

- One sluice for each product on a machine (Adam's on a PC, MICA's on a host or node) serves all its boxes, each with its own socket or VM address, rules, keys and records.
- On a cluster the body's boxes use the node's sluice, which MICA's chart installs. Without MICA, Adam's own chart brings it.
- Adam and MICA on one PC each run their own, so their versions, keys and restarts stay independent.

### Keys

No key is in a body, plugin or computer: the box's sluice puts it in. There are two exceptions:

- the [subscription login](computers.md#two-kinds-of-computer);
- a key inside a raw TCP protocol (ADB, SSH, MQTT), which sits in its connection, since a tunnel cannot put it in.

### A yes for a write token

The yes is given to the host above the body: garam, or the command line on a PC. The host tells sluice through sluice's own versioned interface, which sluice owns. The body is not on that path. The question shows the place and the right as sluice states them, and the person answers once, at the host.

This yes is the door's, not the [approval checker](core.md#lasting-actions)'s: a write token needs it whether or not the approval checker is on.

### A connection to something outside

A connection to a phone, a robot or a remote computer runs in a box of ours. It has a door for exactly the address its spec names, a private one only if named in full. sluice carries HTTP, WebSocket and any TCP protocol through a tunnel to that address. UDP and discovery on a local network are not carried in v0.1.0. The launcher hands a USB device in.

### What is not in a box

What is not in a box has no sluice. A phone's or a robot's own network use, and that of a person's own PC outside the sandbox, is not limited, seen or recorded by us. Its own protections are all there is. The documents for users say this where such a device is attached.

### What sluice needs

The work is in [sluice#51](https://github.com/garamsh/sluice/issues/51):

- being built into a product: Adam on a PC, and MICA on one host, start it, write its table of boxes and allowed hosts, seal its keys and restart it;
- one process for many boxes, each with its own Unix socket or VM address, rules, keys and records;
- a plugin of a body as a box of its own, apart from the body's computers; in a cluster each plugin container gets its own socket from the body's launcher, and a call without an identity is refused;
- a connection allowed one named address, a private one only when named in full, with HTTP, WebSocket and TCP through a tunnel;
- a route to a model that carries a list of models and a spending limit, for a computer with an engine inside;
- a write token given out only after a person's yes, once and for a short time, told to it by the host through a versioned interface that it owns;
- documents that say what sluice is, and what it does not stop.

And in [sluice#52](https://github.com/garamsh/sluice/issues/52):

- a WebSocket upgrade on an opened host with the key put into the handshake. In sluice at commit `48a01c7d7e2a4a0e660a4faafdc30a0d0dee250b`, `internal/gateway/substitute.go` answers 501 to a request to change protocol that the gateway has to put a key into, and realtime models need one;
- use counted where the protocol reports it, and the connection closed when a limit is reached or a right is taken away;
- both directions streaming, with no added buffering.

## Rationale

- [ADR 0012](adr/0012-sluice-is-the-door-of-each-box-we-close.md): the door of each box, the plugin containers of a cluster, one process for each product, and what is not in a box.

## Open questions

- Whether plugin containers in a cluster are isolated from each other: the tests of [step 5](order.md#the-steps).
- How a device that speaks UDP or is found on a local network is reached: settled when the first phone or robot needs it, after v0.1.0.
- The work sluice needs is in [steps 2 and 7](order.md#the-steps).
