# ADR 0008: The Body contract is gRPC with an event stream

> Status: accepted; on a small board its messages go over a Unix socket without gRPC ([ADR 0032](0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md))
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

garam or any host drives one body: it gives a spec and input, and reads events. garam's present engine contract uses long polls ([code map](../evidence/garam-code-map.md)). External protocols for agents exist and change on their own schedules ([prior art](../evidence/prior-art.md#3-agents-and-events)).

[Interface conventions](../../convention/interfaces.md) ask two production implementations of a boundary for v1. This contract has one server by nature, Adam's core, and MICA's Computer contract has one server by nature, MICA. What the rule protects against is a contract shaped by one side.

### Options rejected

| Option | Why not |
|---|---|
| MCP as the contract | requests and answers in text; no stop, no frames, no order |
| A2A or ACP as the contract | task-level or editor-turn messages |
| Long polls as today | up to 50 s of delay and no ordering of stop |
| One contract shared with plugins and computers | it would carry the needs of network clients and of local child processes at once |
| A second server built to satisfy the rule | it would not be a production implementation anyone runs |
| Trusting whoever can reach the socket | a box that reached it could answer its own `ask` |
| One right for every caller | whoever may read events could approve or reconfigure |
| Dropping the rule of two | the rule stays for the other contracts and catches a contract shaped by one side |

## Decision

The Body contract is gRPC with an event stream that a host reads from a cursor. MCP, A2A and ACP stay adapters at this edge.

Every caller is authenticated, by the peer identity of a socket that is in no box, or by a token or client certificate over a network, and no box can reach the contract. The rights to read events, say, answer an ask, configure and resume are separate, and whoever has any of them may halt or cancel, since both only take away. Attaching a device, checkpoint and changing the spec need the right to configure, since each changes what the body is or copies it out. An answer records who gave it.

The rule of two production implementations stays, and the Body and Computer contracts are exceptions to it. For each, the risk it covers is answered by a fake server that passes the conformance suite, a suite that is black-box, and at least two independent production callers: the command line and garam for the Body contract; the `mica` command, garam's screen page and Adam's MICA connection for the Computer contract.

## Consequences

- A host resumes after a lost connection from its cursor.
- An external protocol can change without changing the inside.
- A browser host needs something between it and gRPC.

## Signs the decision was wrong

- Hosts mostly speak one of the adapter protocols and the adapter loses what they need.
- The main host cannot use gRPC.
- A caller needs something that only the one server can answer.
