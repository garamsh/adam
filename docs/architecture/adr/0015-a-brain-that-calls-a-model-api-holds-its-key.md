# ADR 0015: A brain that calls a model API holds its key

> Status: accepted; that all cluster bots move in one round, and so when the swap at the gateway is removed, is changed by [ADR 0017](0017-the-first-version-runs-the-cluster-bots-on-commands-and-files.md); which process is the brain, what it may use and keep, and who sums up the use are changed by [ADR 0035](0035-a-body-has-one-conversation-and-the-part-that-calls-the-model-does-nothing-else.md)
> Date: 2026-12-26

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0012](0012-sluice-is-the-door-of-each-box-we-close.md) keeps the key of a model API out of every plugin: sluice puts it into the request, outside the box. That rule comes from agents that run commands where they think, so that whatever they can reach, a page that captures them can read. A brain plugin of Adam that calls an API is built the other way: the brain, the computer and the outputs are apart, and the model acts only through devices. It has no way to read the inside of its own brain. The owner decided on 2026-12-26.

### Options rejected

| Option | Why not |
|---|---|
| sluice puts the key of a brain's API in, as ADR 0012 says | it guards against a reader that this split already keeps out, and sluice has to open the brain's connection and know each API's handshake, a realtime API's WebSocket among them |
| The key in the core, which calls the model for the brain | the core would know models, and every event passes the process that holds the key |
| The key for every plugin of the body | a plugin that calls no model has no use for it |
| The same for Claude Code and Codex | they run commands where they are, so what holds the key can be read by what the model runs |

## Decision

The process of a brain plugin that calls an LLM API or a realtime API holds that API's key. This amends ADR 0012, whose sentence "No key is in a body, plugin or computer" no longer holds for such a key. Its list of what the launcher puts in a plugin's box gains one thing: the key of a model API, in the box of the brain that calls it. [ADR 0005](0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md) repeats that list, and it gains the same.

- **Only that process holds it.** The key is in no other plugin's box, in no child process, in no crash dump, in no text that goes to the model, in no error or record, and in neither the journal nor any saved state, a brain's state blob and a checkpoint included. The body's spec names the key and never contains it. The key is not given by an environment variable or on a command line.
- **The brain plugin checks the model before it calls.** It calls only a model that the body's spec lists, and refuses any other without a request.
- **It rests on one condition: nothing the model can ask for reads the brain's process or its files.** It does not hold when a brain plugin has a tool of its own that runs commands or reads files, or when any device, of this body or another, can act outside a box on the machine the brain runs on: by commands or files, by a screen with a keyboard or pointer, or by a browser. This way of holding a key cannot be used there. Adam refuses such a device and such a brain on one machine, when a body starts and when a device is added.
- **It is not for an engine that acts by itself** ([ADR 0007](0007-an-engine-that-acts-by-itself-runs-behind-a-brain-plugin-outside-every-route.md)). ADR 0007 stands: no API key is in the computer such an engine runs in.
- **All cluster bots move to Adam in the round that builds it**, and the way a cluster swaps a model's key in at the gateway is removed when they have moved. Whether Claude Code and Codex stay among the cluster bots is not decided here.
- **Where an organisation limits internet access, the limit is held at the computer**, on MICA's side. The brain plugin then turns on no tool that runs at the model's provider, such as web search, fetching an address or an MCP server the provider calls, since the provider would open what the computer may not.
- **The host sets a limit on use, and the brain reports what it used, where the API tells it.** For the cluster bots the host is garam. Who stops a brain that is over its limit is not decided here.

The rest of ADR 0012 stands: sluice is the door of each box, with allowed hosts and records, a brain's door is given model hosts only, and a write token needs a person's yes.

## Consequences

- A realtime API's WebSocket passes sluice as a tunnel, and sluice needs no code for its handshake.
- In a tunnel sluice reads nothing, so it records the connection and not the model or the tokens. Checking the model and reporting use are the plugin's work.
- A fault in a brain plugin can now leak a key, so its errors, records, saved state, child processes and crash dumps are tested for it.
- A brain that calls a model API cannot, by this decision, run on a person's own PC while a device acts outside a box there. Another way for that setup is settled before the first such device is attached.
- That no other plugin reaches the key rests on the isolation between plugins, which in a cluster is not claimed until its tests in step 5 pass.
- A brain plugin by a third party that calls an API is trusted with the key it is given.

## Signs the decision was wrong

- A key is found in a prompt, a record, an error, the journal, a saved state or a crash dump.
- Brains commonly need a tool that runs in their own process.
- An organisation needs a limit on models that holds although the brain plugin is faulty.
