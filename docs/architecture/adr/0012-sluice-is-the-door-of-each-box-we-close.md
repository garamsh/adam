# ADR 0012: sluice is the door of each box we close

> Status: accepted; "v1.0.0" in it means Adam v0.1.0 ([ADR 0014](0014-a-contracts-name-carries-its-stage-and-the-target-called-v1-0-0-is-adam-v0-1-0.md)); that no key is in a plugin or its box is superseded for the key of a model API by [ADR 0015](0015-a-brain-that-calls-a-model-api-holds-its-key.md); that Adam has one sluice for all its boxes on a PC is superseded by [ADR 0019](0019-on-a-pc-each-body-has-a-sluice-of-its-own.md)
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A plugin, an engine or a command must reach only the hosts its spec allows, and should hold no key. A body also drives things that are not ours to close: a phone, a robot, a person's own PC. In a cluster the containers of one Pod share a network. The owner decided on 2026-12-22.

### Options rejected

| Option | Why not |
|---|---|
| sluice as a layer under everything | it promised what it cannot do for a phone or a robot, and made one more product to install |
| One sluice process for each box | the same keys would be held many times, and every idle box would cost memory |
| One sluice on a PC shared by Adam and MICA | their versions, keys and restarts would depend on each other |
| Telling a Pod's plugins apart by network policy alone | the containers of one Pod share a network |
| Trusting each container to use only its own socket | a shared network and abstract Unix sockets would let one plugin reach another |
| The core as the launcher | the process that starts boxes and holds the Pod's identity would be the one every event passes |
| The body carrying a person's yes to sluice | a plugin of the body could then try to say yes |

## Decision

sluice is the door built into each box we close, a MICA computer or an OS sandbox, and a plugin container in a cluster. It is a part of MICA and of Adam, in a repository of its own. Nothing in a box reaches a network except through its sluice, which puts keys in outside the box and keeps records.

The launcher is a process of its own beside the core, in no box. The PC sandbox connection asks it to open a box with the files the spec names.

In a cluster the host makes the Pod from the spec, plugins connect to the core, and a changed set of plugins is a new Pod. Each plugin is a container with no added rights in the body's Pod, started through a wrapper of ours that forbids IP sockets (seccomp) and abstract Unix sockets outside its own box (Landlock scoping, Linux 6.12 or later). The Pod's network policy lets it reach only the node's gateway, and the body's launcher, which holds the Pod's identity, gives each plugin container its own socket on a volume no other container mounts. What a plugin may reach is decided by its socket, and a plugin that goes to the gateway by the network instead is refused.

A plugin's box holds only what the launcher put there: the core's sockets, at most one gateway socket and the local endpoints its spec names; the one exception is the PC sandbox connection's box, which also holds the launcher's socket, and the launcher opens only boxes and files that the spec names. A connection to something outside has a door for exactly the address its spec names, which carries HTTP, WebSocket and any TCP protocol through a tunnel, and no UDP or local discovery in v1.0.0.

No key is in a body, plugin or computer, with two exceptions: a subscription login, and a key inside a raw TCP protocol (ADB, SSH, MQTT), which sits in its connection. A brain's door is given model hosts only, since any other host is a hand that no checker sees. A yes for a write token is given to the host above the body, which tells sluice through a versioned interface that sluice owns; the body is not on that path, and that interface stands beside the four contracts of garam, Adam and MICA.

One process for each product on a machine serves all its boxes, each with its own socket or VM address, rules, keys and records. On a cluster the body's boxes use the node's sluice, installed by MICA's chart, or by Adam's own without MICA.

What is not in a box has no sluice: a phone's or a robot's own network use, and that of a person's own PC outside the sandbox.

## Consequences

- A plugin that needs an IP network inside its own box cannot run in a cluster in v1.0.0.
- The isolation of plugin containers is not tested. Until its cluster tests in step 5 pass ([adam#7](https://github.com/garamsh/adam/issues/7)), it is claimed for a PC only.
- A device that speaks UDP or is found by discovery on a local network cannot be attached in v1.0.0.
- A user installs one product with a door, not a gateway.
- A fault or a break-in in the shared process touches all boxes of that machine. That is the price of sharing it.
- While a product's sluice is down, nothing leaves its boxes on that machine, so brains that call a model wait; the product starts it again.
- What a phone or a robot does on its own network is not limited, seen or recorded, and the documents for users say so where such a device is attached.
- What must hold whatever the hand is, such as no write without a yes, can be held at a door only for what is in a box.

## Signs the decision was wrong

- Harm comes through a device outside every box that users believed to be limited.
- A fault in the shared process takes down many boxes often enough to matter.
- A plugin in a cluster reaches the gateway as another plugin.
