# Boxes

Governs the boxes a body closes, the door to the network in each, the keys that stay outside them, and what is not in a box.

This is the accepted design for v1.0.0. Nothing described here is built.

## Current decisions

### Boxes and their door

A **box** is something we close: nothing in it reaches a network except through its sluice. sluice is a part of MICA and of Adam, kept in a repository of its own: allowed hosts, keys put in outside the box, and records. It does not see commands or clicks. The person who uses a box sees one product with a door, not a gateway to install.

| Box | What runs in it | How it is closed | Its door |
|---|---|---|---|
| MICA computer | the computer's programs, and an engine of the kind [engine inside](computers.md#two-kinds-of-computer) | the VM; the node sends its traffic to the gateway and drops the rest | MICA's sluice |
| OS sandbox on a PC | one plugin (a brain, a connection), or the commands of the PC sandbox | bubblewrap or Seatbelt: no network; only the sockets and local endpoints the launcher puts there | Adam's sluice |
| Plugin container in a cluster | one plugin | a container with no added rights in the body's Pod; the Pod's network policy lets it reach only the node's gateway, which refuses whoever shows no identity | the node's sluice, through a Unix socket mounted only in that container |

- A brain plugin for an LLM API calls its model from its own box, and the key is put in at that box's door. The core has no door and needs none.
- In a cluster the containers of one Pod share a network, so the network policy alone cannot tell plugins apart. The body's launcher holds the Pod's identity and gives each plugin container its own socket, on a volume that no other container mounts. What a plugin may reach is decided by its socket. A plugin that goes to the gateway by the network instead is refused.

### What a plugin's box holds

A plugin's box holds only what the launcher put there: the core's sockets, at most one gateway socket, and the local endpoints its spec names, such as MICA's socket for the MICA connection or a USB device. The launcher puts MICA's socket into the MICA connection's box. A plugin has no network and no path to another plugin.

### One process for each product on a machine

- One sluice for each product on a machine (Adam's on a PC, MICA's on a host or node) serves all its boxes, each with its own socket or VM address, rules, keys and records.
- On a cluster the body's boxes use the node's sluice, which MICA's chart installs. Without MICA, Adam's own chart brings it.
- Adam and MICA on one PC each run their own, so their versions, keys and restarts stay independent.

### Keys

No key is in a body, plugin or computer: the box's sluice puts it in. The [subscription login](computers.md#two-kinds-of-computer) is the one exception.

### A connection to something outside

A connection to a phone, a robot or a remote computer runs in a box of ours. It has a door for exactly the address its spec names, a private one only if named in full. sluice carries HTTP, WebSocket and any TCP protocol through a tunnel to that address. UDP and discovery on a local network are not carried in v1.0.0. The launcher hands a USB device in.

### What is not in a box

What is not in a box has no sluice. A phone's or a robot's own network use, and that of a person's own PC outside the sandbox, is not limited, seen or recorded by us. Its own protections are all there is. The documents for users say this where such a device is attached.

### What sluice needs

- A plugin of a body as a workspace of its own.
- A WebSocket with a key put in. In sluice at commit `48a01c7d7e2a4a0e660a4faafdc30a0d0dee250b`, `internal/gateway/substitute.go` answers 501 to a request to change protocol that the gateway has to put a key into, and realtime models need one.
- Running as a part of Adam on a PC, which then writes its table and seals its keys.

## Rationale

- [ADR 0012](adr/0012-sluice-is-the-door-of-each-box-we-close.md): the door of each box, the plugin containers of a cluster, one process for each product, and what is not in a box.

## Open questions

- How a device that speaks UDP or is found on a local network is reached: settled when the first phone or robot needs it, after v1.0.0.
- The work sluice needs is in [steps 2 and 7](order.md#the-steps).
