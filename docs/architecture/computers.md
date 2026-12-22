# Computers

Governs how a body uses computers: the two kinds, engines inside, the PC sandbox, identity, secrets and network.

This is the accepted design for v1.0.0. Nothing described here is built.

The Computer contract itself, its devices and MICA's drivers are [MICA's design](https://github.com/garamsh/mica/blob/dev/docs/architecture/v1.md).

## Current decisions

### What a body relies on

- How a body is connected to a computer: This part is being decided.
- The one call every computer has is `describe`. A client needs a URL and a credential.
- The base capabilities, which MICA and the PC sandbox always have, are `exec`, `terminal`, `files`, `ports` and `sleep` (wake and pause).
- A `session` gives devices under a lease. v1.0.0 builds `monitor`, `pointer`, `keyboard`, `speaker`, `microphone` and `elements` (the tree of buttons and text).
- The main hand of a brain that works by commands is `process` in the session: it starts with a key and can be attached again after a lost connection. `exec` stays as the short form.
- A position is in pixels of a named observation. The computer converts, so scaling never reaches the brain.
- A browser moves from garam into Adam. As what it attaches: This part is being decided.

### A person at the computer

- A person at the device wins at once. `acquire` states a role, person or agent, that the policy has to grant, so the computer knows which is which.
- A person's first input raises the generation, lets go of the agent's held keys and refuses its later actions until the person releases, or has been still for a time the lease names.

### Two kinds of computer

The body and its computer are two identities with separate rights. The body may reach its models and its computers.

| | plain | engine inside |
|---|---|---|
| For | every brain outside the computer | Claude Code, Codex |
| Model hosts | none | one named route, with a list of models and a spending limit |
| Login of a subscription | never | only on the owner's own PC |
| If a page captures it | it gains no model and no other computer | it can spend on that route up to the limit; accepted |

A computer of the kind engine inside is shared with no other brain.

### The PC's own sandbox

- A light computer without a VM: bubblewrap on Linux, Seatbelt on macOS. Base capabilities only.
- It is Adam's default computer and lives in this repository, so Adam alone runs on a PC.
- It starts from garam's `hostworkspace`.
- How it is attached to a body: This part is being decided.

### Identity, secrets and network

- A token names the owner (`sub`) and the agent acting (`act`), for one audience, for 10 minutes, bound to a key the gateway holds (garam's bot identity standard, of 2026-12-21).
- Alone, Adam and MICA use a local socket's peer identity or an operator's certificate authority.
- Rights are decided when a device is acquired, not per click, by the policy server (OpenID AuthZEN), or by the cluster's RBAC or the built-in rule where there is none.
- Each renewal of a lease carries a fresh token. The computer checks the token's binding to its key and asks the policy again, so a lost right ends the lease within one renewal.
- No key is in a body, plugin or computer: sluice puts it in. The subscription login above is the one exception.

### What sluice needs

- A body as a workspace of its own.
- A WebSocket with a key put in. In sluice at commit `48a01c7d7e2a4a0e660a4faafdc30a0d0dee250b`, `internal/gateway/substitute.go` answers 501 to a request to change protocol that the gateway has to put a key into, and realtime models need one.
- Running alone under Adam, which then writes its table and seals its keys.

## Rationale

- The PC sandbox lives in Adam so that Adam alone runs on a PC.
- The two kinds keep a model route out of a computer that does not need one.
- VNC as the device contract was rejected: screen and hands on one link, no observation number, a 55 ms loop.
- The ADRs numbered 0006 (computers) and 0007 (engines) are kept for these. This part is being decided.

## Open questions

- How an element tree and a screen are joined under one observation is answered with the `elements` driver ([step 7](order.md#the-steps)).
- The macOS sandbox has not been tried.
- `sleep` is a base capability that the PC sandbox has, and what sleep does there is not decided. [Step 1](order.md#the-steps) settles it with the contract's fields.
