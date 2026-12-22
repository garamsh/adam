# ADR 0008: The Body contract is gRPC with an event stream

> Status: accepted
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

garam or any host drives one body: it gives a spec and input, and reads events. garam's present engine contract uses long polls ([code map](../evidence/garam-code-map.md)). External protocols for agents exist and change on their own schedules ([prior art](../evidence/prior-art.md#3-agents-and-events)).

### Options rejected

| Option | Why not |
|---|---|
| MCP as the contract | requests and answers in text; no stop, no frames, no order |
| A2A or ACP as the contract | task-level or editor-turn messages |
| Long polls as today | up to 50 s of delay and no ordering of stop |
| One contract shared with plugins and computers | it would carry the needs of network clients and of local child processes at once |

## Decision

The Body contract is gRPC with an event stream that a host reads from a cursor. MCP, A2A and ACP stay adapters at this edge.

## Consequences

- A host resumes after a lost connection from its cursor.
- An external protocol can change without changing the inside.
- A browser host needs something between it and gRPC.

## Signs the decision was wrong

- Hosts mostly speak one of the adapter protocols and the adapter loses what they need.
- The main host cannot use gRPC.
