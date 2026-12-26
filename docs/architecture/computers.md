# Computers

Governs how a body uses computers: the MICA connection, the PC sandbox, the two kinds of computer and identity.

This is the accepted design for Adam v0.1.0. Nothing described here is built.

The Computer contract, which is MICA's own for a person's program as much as for Adam, its devices and MICA's drivers are [MICA's design](https://github.com/garamsh/mica/blob/dev/docs/architecture/target.md).

## Current decisions

### The MICA connection

A body reaches a MICA computer through a [connection](devices.md#connections) that speaks MICA's Computer contract and registers `monitor`, `pointer`, `keyboard`, sound, `elements`, `command` and `files`. MICA's session has devices of its own, and the connection translates.

- The connection gets a credential, or on one host a socket of its own, that opens only the computers its spec names, in the role agent only. MICA's side of this is in [its design's pull request](https://github.com/garamsh/mica/pull/1378).
- Both sides use the same outside standards: pixels of a named picture, evdev key codes with the text beside them, nanoseconds, PCM. So translating is renaming, not computing.
- Frames are not copied. MICA hands its sealed, read-only slots as descriptors on its Unix socket; the connection hands the same descriptors on, and gives a slot back to MICA when Adam's last reader is done. This holds when the format is one that the kind lists; otherwise, and over a network where the picture must be decoded, the connection writes into slots of its own.
- Drift is caught in this repository, since MICA knows nothing of Adam: the connection's tests run the `monitor`, `pointer` and other suites through the real connection against MICA's published fake, for the pinned MICA release and, every night, for its latest.
- The cost is one more process on the path: expected about 10 µs each way from the [measurements](speed.md), and measured in [step 4](order.md#the-steps).

A position is in pixels of a named observation. The computer converts, so scaling never reaches the brain.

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

- A light computer without a VM: bubblewrap on Linux, Seatbelt on macOS. It cannot sleep: there is no VM to keep, and an idle sandbox is ended and started again.
- It is Adam's default computer and lives in this repository, so Adam alone runs on a PC.
- It starts from garam's `hostworkspace`.
- It is a [connection](devices.md#connections) that registers `command` and `files`. It does not serve MICA's Computer contract and needs no protocol of its own on the wire. It asks the [launcher](plugins.md#launcher) to open a box with the files the spec names.
- It is [contained](core.md#lasting-actions) only with a folder made for the agent. It registers an identity that the launcher makes when it makes that folder. A person's own folder has none, so it is never contained.
- The [approval checker](core.md#lasting-actions) is off until it is turned on: by one line in the body's spec, or by one option of the command line on a PC. With it on and a person's own folder, the command line asks once for a hold with patterns.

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

- How an element tree and a screen are joined under one observation is answered with the `elements` driver ([step 7](order.md#the-steps)).
- The macOS sandbox has not been tried.
- How the cluster's RBAC tells the roles person and agent apart when there is no policy server: the role is asked for as a resource of its own at `acquire`, and the exact names are settled in [step 1](order.md#the-steps).
