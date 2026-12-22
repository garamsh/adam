# Code map: what in garam belongs to Adam or MICA

Records, as of 2026-12-22, which garam code moves to Adam or MICA and which requirements must not be lost. It is not kept current. It was written before the design: where its calls differ, [order.md](../order.md#what-moves) wins. It asks for room for training in the contract, which the owner [decided against](../adr/0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md). Paths into a repository that is not public are left out.

Read-only. Nothing was built, run or measured: every claim is from reading code and specs, and **(infer)** marks what I concluded rather than read. Sizes are line counts (`wc -l`, non-test / test, generated code excluded).

Read at `dev`: garam `07248f8b7c12f941afa89f10f5812cb2bc800811`, garam-server `1eefc061cf3ea0ed4df0be1901a0fea6d4c91dce`, sluice `48a01c7d7e2a4a0e660a4faafdc30a0d0dee250b`, mica `7c714c018228be695aa7723058712d1b5e5a6fc3`.

## 1. Conclusion

- **Very little garam code moves as it is.** The seed of Adam is `bot/pkg/screen` + `bot/pkg/browserpin` (eyes and hands) and the two harness adapters with `api/agent` (a brain plugin). Most of `bot/` is garam's way of managing many agents (mailbox, hosting, declarations, tokens, tool proxy, operator) and stays.
- **MICA's code is already in mica.** garam holds only its callers (`sandboxworkspace`, live channel, EgressPolicy) and its contract, `specs/sandbox-capabilities`. That spec should move to mica, but keep the group name `sandbox.garam.sh` for v0.1.0, since renaming it breaks callers.
- **The monitor, mouse and keyboard driver has a start** (mica `plugins/display`: Xvfb, x11vnc, websockify). I found no speaker or microphone anywhere.
- **sluice is neither.** It imports no garam code and says it knows none of its callers. It stays its own project; a brain outside the computer needs its own workspace entry there.
- **The bot module imports nothing of garam outside `bot/`** (ADR-0218), so what moves can be cut out cleanly. garam and Adam are both public.

### What Adam's v1 contract needs that garam's does not have
1. **An approval event.** The engine contract has none: Claude Code runs with `--permission-mode dontAsk`, and the ACP bridge answers `allow_once` by itself. Approval today lives outside the engine, in the desktop.
2. **Push.** Events, assignments, mailbox and declarations are long polls (≤50 s); screen frames come on a timer (about 1/s, at most 2/s).
3. **Latest frame only, by reference.** Today a frame is a whole image (≤4 MiB) sent over SSE.
4. **Stop goes first.** Stop is an ordinary request. I found no call from the bot process to the adapter's stop route; the daemon stops the workspace instead.
5. **A durable resume.** The Claude adapter keeps "resumable" in memory **(infer: an adapter restart starts a new conversation)**.
6. **Room for training without a contract change:** a logical clock and sequence number on every message, episode id, and optional reward/end fields. Nothing in garam has these.

### The main design choice
Claude Code and Codex act with their own hands wherever they run. Two shapes, and Adam's contract should allow both:
- **Engine inside** the computer: one composite "brain with hands" plugin. Adam sends task input and receives events. Today's interface 2 is nearly this.
- **Brain outside:** the engine's built-in tools are off and it gets computer tools. mica ADR 0123 decides such a "workspace MCP"; I found no code for it. Its cluster decision today is the other shape (engine inside the VM).

## 2. Table

Calls: **Adam**, **MICA**, **stays** (garam), **drop**. "No ties" means no non-test import of garam code. Unless said, nothing here uses a garam database.

### bot/pkg

| Package | Does | Size | Used by | Outside contract | Ties to garam | Call, reason, replacement |
|---|---|---|---|---|---|---|
| screen | Drives a browser over CDP; MCP tools; person takeover; frames | 1830/1419 | cmd/garam-bot, daemon | screen tools, daemon SCREEN-1..12 | imports no garam code outside tests; fed through daemon by declaration `screenTargets` | **Adam.** Already the input/output shape. Replace the declaration type with Adam's plugin config; frames pushed by reference |
| browserpin | Fetches the pinned browser | 616/658 | cmd/garam-bot | `bot/browser/chrome-for-testing.json` | none | **Adam**, with the browser target. Moves with the pin file |
| hostworkspace (+guest) | OS sandbox (bubblewrap, Landlock), egress proxy, logins, browser sandbox | 3876/2658 | cmd/garam-bot, daemon | interface 3 | api/egresssocket, publicaddr, workspace, hostnet, guestfile | **Stays.** It is "the PC's own computer", not a microVM. Adam may later want a host-computer plugin |
| containerworkspace | Docker/Podman provider | 1403/720 | cmd/garam-bot | interface 3 | api/workspace, publicaddr | **Stays** |
| podworkspace | Kubernetes Pod provider | 1363/988 | operator cmd/connector | interface 3 | api/workspace, podguest | **Stays** (whether to retire it is a garam question) |
| sandboxworkspace | Client of agent-sandbox; suspend, EgressPolicy | 1298/1217 | connector, workspaceaccess | interface 3; `sandbox.garam.sh` objects | api/workspace, podguest | **Stays** as garam's MICA client. A MICA client library could later take its place |
| podguest | Port-forward and files into a Pod | 344/137 | the two above | none | api/workspace | **Stays** with them |
| guestfile | Safe file writes, no link following | 209/132 | cmd/workspacefile, agenthome, hostworkspace/guest | interface 3 FILE-3 | none | **Stays.** Adam copies it if `agenthome` moves (small) |
| toolproxy | Holds tool credentials, calls tools | 1296/1761 | daemon, operator tool-proxy | interface 8 | api/daemon, tool-proxy, placebinding; identity | **Stays.** Policy and identity of many agents. Adam sees it as an MCP endpoint |
| placebinding | Names a credential's place | 49/48 | operator, toolproxy | value format | identity | **Stays** |
| diskusage, tracing | Helpers | 50/36, 91/164 | cmd/garam-bot, operator | none | none | **Stays** |

### bot/internal

| Package | Does | Size | Used by | Outside contract | Ties to garam | Call, reason, replacement |
|---|---|---|---|---|---|---|
| claudeadapter | Runs Claude Code as an engine | 914/1463 | cmd/claude-adapter | interface 2, port 7700 | api/agent | **Adam** (brain plugin) |
| acpadapter | Runs Codex, opencode etc. over ACP | 1325/1571 | cmd/acp-adapter | interface 2 | api/agent | **Adam** (brain plugin) |
| agentserver | Adapter's HTTP server: tasks, events, stop | 404/0 | both adapters | interface 2 | api/agent | **Adam.** No tests of its own; conformance covers it **(infer)** |
| agenthome | Bot home, worktrees, MEMORY.md | 274/202 | adapters, bot | HOME-1..3 | api/agent, guestfile | **Adam**, with the adapters. Assumes the engine shares the computer's disk |
| harnessproxy | Loopback proxy that adds the key to model calls | 283/64 | adapters | MODEL-1 | api/egresssocket | **Adam**, with the adapters. egresssocket becomes a plain config value |
| memory (+sqlite) | Conversation and entity memory, own SQLite | 1213/1169 | **no importer** (ADR 0040) | none | none | **Drop**, unless Adam wants it as a memory seed |
| bot | Bot loop: mailbox, chat, hosting, tokens, driving the adapter | 6320/6288 | cmd/garam-bot, daemon | interfaces 6, 9; garam mailbox | all garam APIs; identity | **Stays.** It becomes a caller of Adam |
| daemon (+accounts, login*) | Local daemon on a PC | 11021/6397 (subdirs 1212/650) | cmd/garam-bot | interface 12 | nearly all bot APIs | **Stays.** Screen routes and logins are later candidates |
| workspace (+server, files, shell) | gRPC data plane for workspace exec and files | 1263/1895 | `garam-bot workspace` client and MCP, cmd/garam-bot | its proto | none outside itself | **Stays.** Live code |
| podworkspace | Image for conformance runs | 142/52 | no Go importer | none | none | **Stays** (test support; hostworkspace conformance names it) |
| config, hostnet | Helpers | 366/263, 39/0 | cmd, hostworkspace, screen tests | none | none | **Stays** |

### bot/api, bot/browser

| Package | Does | Size | Used by | Call, reason, replacement |
|---|---|---|---|---|
| agent (interface 2) | Engine contract: sessions, idempotent tasks, events, stop, MCP list | 2607/530 | adapters, bot, daemon, operator | **Adam** takes it as the starting point of the brain contract (add approval, push, clock). garam keeps its copy for its first release |
| workspace (3) | Provider API and gRPC wire | 3317/856 | bot, daemon, operator, providers | **Stays.** Not MICA's API: MICA's is the node API |
| workspace-access (7) | Get a workspace, write files, dial a port; DPoP | 3151/1800 | bot, daemon, operator | **Stays** (identity) |
| tool-proxy (8) | Tool calls without credentials in the workspace | 3116/433 | agent, operator, pkg/toolproxy | **Stays** |
| hosting (9) | Assignment and reports | 1729/1458 | bot, daemon | **Stays** |
| daemon (12) | PC daemon API: stop, messages, screen, login | 5444/3290 | cmd, bot, daemon, toolproxy, desktop | **Stays.** SCREEN rules are copied into Adam's contract |
| declaration (1) | Bot objects and manifests | 2485/599 | widely | **Stays.** `plugins` (PLUG-1..3) feeds MICA, `screenTargets` feeds Adam; both pass through |
| bot-token (6) | Bot tokens | 1519/596 | internal/bot | **Stays** |
| cluster-connection | Connector and live channel to garam-server | 4193/7031 | operator, desktop, garam-server | **Stays.** Its calls pass through to MICA's node API |
| tasktool | Task tools for the desktop | 925/348 | desktop only | **Stays** |
| egresssocket, publicaddr, internal | Helpers | 238/83, 93/113, 327/137 | several | **Stays** |
| bot/browser | Browser pin, no code | 0 | browserpin | **Adam** |

### bot/operator and commands

| Package | Does | Size | Call |
|---|---|---|---|
| operator (all) | Applies Bot objects, serves interfaces 6-8 and the connector | 17136/23901 | **Stays** |
| of which livechannel, egressroute, capgate | Pass calls to the node API (`targets.go:17`); read EgressRoute; check capabilities | 687/641, 249/161, 75/65 | **Stays**; they are MICA's consumers |
| of which usage, tokenbroker | Forward sluice usage; serve sluice's TokenBroker | 474/191, 414/624 | **Stays** |
| cmd/garam-bot, workspacefile, acp-adapter, claude-adapter | Binaries | 2079/3827, 548/511, 79, 73 | **Stays**; the two adapter commands go with the adapters to **Adam** |

### Specs, garam-server, mica, sluice

| Item | Does | Size | Used by | Call, reason |
|---|---|---|---|---|
| specs/sandbox-capabilities rc.4 | Node API, annotations, EgressPolicy, EgressRoute, Snapshot, TrustPolicy | node-api 247, openapi 645, conformance 119, plus CRDs | mica, operator, sandboxworkspace | **MICA.** It is MICA's contract already |
| specs/bot-identity (draft 0.1.0) | Tokens, delegation, device keys, three off switches | spec 659, no code | garam, garam-server | **Stays.** Identity is garam's |
| garam-server screen path: `bot-screen.tsx`, `bot-workspace-ports.ts`, `internal/preview`, `internal/livechannel` | Person watches, then operates, port 6080 | 196 + 188 + 1083/336 + 399/140 | platform-web | **Stays.** Person-facing access control over MICA's ports |
| garam-server terminal path | Live channel `POST .../terminal` | part of livechannel | none found in platform-web | **Stays** |
| mica lib/nodeapi | wake, pause, exec, terminal, files, ports | 687/207, std lib only | mica bench, internal | **MICA.** Adam's computer plugin calls this |
| mica lib/workspaceapi, lib/plugin | Workspace objects; plugin format | 1091/354, 197/93 | mica internal, trust | **MICA** |
| mica plugins/display | Virtual screen, VNC :5900, web :6080, 1280x800 | 122/219 | workspaces that ask | **MICA.** Seed of the monitor/mouse/keyboard driver; no audio |
| mica plugins/engines | Installs Claude Code and Codex in the VM | 122/135 | same | **MICA** for now; it is packaging. Could follow the adapters to Adam, as MICA is general purpose |
| sluice egressapi, sealed, tokenapi | Gateway table, sealed secrets, token broker | 1430/990, 358/285, proto | operator, desktop | **Neither.** Stays sluice |
| sluice internal/*, cmd | Gateway, providers, keys, CA, usage events | gateway 2857/4387, core 1194/654, provider 1052/907 | sluice | **Neither** |

mica and sluice import no garam Go code. garam imports `sluice/tokenapi` (operator) and `egressapi` (desktop). garam-server imports garam's cluster-connection API.

## 3. One task today

### On a PC

1. garam-server (chat or mail) or the desktop UI hands a message to the desktop app.
2. The app puts it to the `garam-bot` daemon over a unix socket (interface 12, MSG-1).
3. The daemon starts `garam-bot run` (the same binary; assignment by long poll, interface 9).
4. The run acquires a workspace from the daemon (interface 7): `hostworkspace`, a bubblewrap sandbox. It writes token files and dials in.
5. Over HTTP on port 7700 with a bearer token it opens a session and posts a task to `claude-adapter` or `acp-adapter`, which runs `claude -p --output-format stream-json`.
6. Model calls with the person's own login go from `claude` through the sandbox egress proxy to the provider. With an API key they go through `harnessproxy` (loopback), the egress proxy and the bot's sluice LLM socket.
7. Commands run in Claude's own shell, in the same sandbox. Bot and screen tools are MCP over unix sockets bound into the sandbox; the daemon's `pkg/screen` drives a separate browser sandbox over a CDP pipe.
8. The result goes back as a stream, then adapter events, then the run's report (interface 9); the daemon keeps it (MSG-5) for the desktop.

### On a cluster

1. garam-server holds the declaration; the connector long-polls outward for it and makes a Bot object.
2. The operator's controller starts a bot Pod running `garam-bot run --bot-file`, which long-polls the bot's mailbox and chat on garam-server.
3. It gets a token (interface 6) and a workspace (interface 7, through the connector): `sandboxworkspace` creates a Sandbox object.
4. The kube-apiserver, kubelet, containerd, the MICA shim, the node agent, the daemon, the VMM and the guest agent (vsock) start the container. A dial is a Pod port-forward relayed by the connector.
5. `claude-adapter` on port 7700 runs `claude -p`. Model calls go through `harnessproxy` and the sluice LLM listener on the node (a placeholder for a sealed key, API key only). Commands run in Claude's shell inside the VM.
6. The result goes as events to the bot Pod, which posts the reply to garam-server; reports go through the connector.
7. A person's terminal, files and screen go from the browser through garam-server's preview and live channel to the connector (which dials out), the node API and the guest.

### What a brain outside the computer breaks

1. **Own hands.** Built-in shell and file tools act where the engine runs. Keep the engine inside, or turn them off and give it computer tools. The node API has exec (answers once, no streaming), terminal (streaming) and files.
2. **Egress identity.** sluice's key placeholders, model allow list, limits and usage are per workspace. The outside brain needs its own entry, or usage is not tied to the bot **(infer)**.
3. **Logins.** A subscription login must stay where the engine runs; on a cluster only API keys work.
4. **Files.** Home, MEMORY.md, task worktrees and attachments sit on the computer's `/workspace`. The brain must read them through the files API, or memory moves to Adam.
5. **Same-machine assumptions.** Port 7700 token files, tool unix sockets and the loopback proxy.
6. **Task environment values** go into the harness process; they must instead go into each command's environment on the computer.
7. **MICA behaviour.** The node API refuses exec, files and terminal when the Pod refers to a secret (`lib/podpolicy`). The idle pauser counts only node API calls, wake-proxy connections and shim execs (`host/internal/node/sleep.go`), so an engine working alone inside a VM, with none of these, may be paused **(infer, not tested)**.

**Claude Code and Codex inside** fit as brain plugins with a declared trait "acts by itself": Adam passes input and approvals, and receives events, without carrying their commands. For that, Adam's contract must not assume every action passes through Adam.

## 4. Requirements not to lose

Paths are under `garam/bot/` unless a repo is named.

| Requirement | What the code does | Where |
|---|---|---|
| Login folders | The user's Claude folder is never read, copied or renamed; engine login is bound read-write; the daemon never reads a login; a login code stays in memory; subscription only on a PC | `pkg/hostworkspace/claudefolder.go:10-30`, `account.go:14-29`, `sandbox.go:267-270`; `cmd/garam-bot/daemon_sandbox.go:65,132-160`; `internal/daemon/claudelogin.go:18-35`, `botsignin.go:31-160`; `api/daemon` README LOGIN-2, LOGIN-7; `api/agent` README MODEL-1 (lines 78-85) |
| Resumption | Resume with the same session; retry on another account; an unacknowledged turn comes again under the same task id; done work is acknowledged, not redone; tasks are idempotent | `internal/claudeadapter/adapter.go:72-74,184-229`; `internal/bot/driver.go:537-575,784-800`, `chat.go:40-44`, `drain.go:8-16`; interface 2 TASK-1; interface 12 MSG-4..7 |
| Approval by a person | Messages and tasks are held until a person approves or refuses; one decision point; screen actions confirmed per task; an organisation can forbid a tool call | `internal/daemon/screen.go:51-129`; `api/daemon/v1alpha1/doc.go:98-102` |
| Engine never blocks on a question | Nothing asks; allowed and disallowed tool lists | `internal/claudeadapter/limits.go:18-37`; `internal/acpadapter/adapter.go:604-619` |
| Cancellation | Stop ends the task with outcome "stopped"; ACP gets `session/cancel`, 10 s grace, then kill; Claude process is cancelled, 5 s wait; stop now or after current; stopping cancels the screen call in hand | `internal/agentserver/server.go:246`; `internal/acpadapter/adapter.go:61-63,544-547,730-736`; `internal/claudeadapter/adapter.go:249,259`; interface 2 TASK-2; interface 12 STOP-1..10, SCREEN-4 |
| Screen hand-over | A person holds the screen, the bot's call is cancelled with `taken-over`, input only while held, 1-minute lease, explicit release | `pkg/screen/person.go:93,130,166,199`, `server.go:122,270-310`; interface 12 SCREEN-4,5,8,9,12; garam-server `platform-web/.../bot-screen.tsx` |
| Egress | Only listed hosts and ports; model calls leave through the Bot's sluice socket; per-workspace policy | `pkg/hostworkspace/egress.go:29-62,155-212`; `pkg/sandboxworkspace/egress_policy.go:16-27`, `principal.go:9-16` |
| Secrets | No secret in the workspace; placeholders swapped outside; keys re-read per request; task values in memory only; values never logged | `api/agent` README CRED-1, ENV-1/2; `api/tool-proxy` SEC-1..4; `internal/harnessproxy`; sluice `docs/architecture/egress.md:38,53,60` |
| Pause and off | Stop suspends the sandbox and keeps the disk; a workspace stopped by a limit is not restarted by its caller; idle VMs pause; three separate off switches | `pkg/sandboxworkspace/lifecycle.go:144-200,388-450`; interface 3 LIFE-3, LIFE-6, DATA-1; mica `host/internal/node/nodeapi.go:387,395`, `sleep.go:235,279-302`; `specs/bot-identity/spec.md:452-464` |
| Usage records | Tokens per workspace, model and minute; request and token limits; secret use and seal failures; held until garam accepts | sluice `egressapi/usage.go:5-26`, `records.go:5-22`, `internal/events`; `operator/internal/usage/receiver.go:115`, `buffer.go:43-87`; `api/cluster-connection/v1alpha1/usage.go:19-75`; garam-server migration `000154_bot_model_usage` |

For Adam's v1 contract the first five rows are contract matters. Egress, secrets and usage belong to the gateway and MICA; Adam only has to carry an identity that lets them apply.

## 5. Drop

Only `internal/memory` has no user. Everything else read is in use. mica's removed Machine providers are already gone from interface 3; some naming text remains in its README.

## 6. Order of moving

Each step leaves garam building and working.

| Step | Where | What | garam changes |
|---|---|---|---|
| 0 | adam | Write the contract (input, output, brain; approval, push, frames by reference, ordered actions, stop first, sequence and clock fields). Start from `api/agent` and the SCREEN and STOP rules | none |
| 1 | mica | Finish the display driver (input and frames Adam can consume), add audio, decide ADR 0123 | none |
| 2 | adam | Build the MICA input/output plugin on the node API and display driver; copy screen and browserpin as the browser target; copy the adapters as brain plugins | none; two copies exist for a time |
| 3 | mica | Move `specs/sandbox-capabilities` in, group name unchanged | after garam's first release: repoint the module path and links |
| 4 | garam | Replace the adapters with Adam's images or binaries, still speaking interface 2 (Adam keeps a compatibility face) | after the release |
| 5 | garam | Replace `pkg/screen`, browserpin and the pin with Adam's screen plugin, running as a process the daemon starts, not a Go import | after the release |
| 6 | garam | Delete the old copies and `internal/memory` | after the release |

Steps 0 to 2 can start now without touching garam. The cost of the copies is that fixes to screen or adapters in garam must be carried over until steps 4 and 5.

## Not checked

- Nothing was run, so the two paths are as the code and docs describe them.
- ADR 0123 "not built" rests on finding no MCP code outside mica's tests.
- That the bot process never calls the adapter's stop route rests on a text search of `internal/bot`.
- garam-server was read only for the screen, terminal, approval and usage paths.
