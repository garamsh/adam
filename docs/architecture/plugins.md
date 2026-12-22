# Plugins

Governs what a plugin is: manifest, roles, device limits, the launcher, brains, memory and the languages they are written in.

This is the accepted design for v1.0.0. Nothing described here is built.

## Current decisions

### Manifest

- A plugin is one process. It speaks protobuf over a Unix socket, and large data passes by file descriptor.
- Its manifest declares: name, version, contract version, roles, streams it gives, action types it takes, settings, and for each stream and action type its schema, unit, range, highest rate and delivery class.
- Streams may appear and go while running (a monitor turned on, a USB arm unplugged). Nothing assumes text, a fixed step, a fixed number of channels, or one answer per request.

### Roles

- **device**: gives observations, takes actions, or both. A sense gives only, a hand takes only. What is seen and touched together (a browser, a computer, a robot) is one device, so its actions name its own observations.
- **brain**: takes observations and gives actions.
- A role for checking actions: This part is being decided.

Any plugin may be given the right to `halt` or `cancel`. That is the reflex path: a voice plugin that hears "stop", a sensor that sees a collision. It does not pass through the brain, because it can only take away.

### Limits a device declares

The device's own program enforces them:

- the longest time without a fresh command while it moves;
- what each continuous value does then: hold, zero, or a named safe state;
- whether it must be re-armed afterwards.

A brain that hangs is caught by this, not only one that dies. A machine that must be safe without its program needs that in its hardware.

### Launcher

The core starts every plugin through a launcher.

- On a PC: in the [PC sandbox](computers.md#the-pcs-own-sandbox), with its own files, no network, and a gateway socket of its own if its spec lists hosts.
- In a cluster: as a container of its own in the body's Pod, whose network policy lets nothing out but the gateway.

A plugin sees no other plugin's files, memory or state.

### Brains

- Exactly one brain holds each device at a time. Others watch, and send `propose` to the holder. The holder, or the host above the body, may `hand over`.
- A brain's working state is an opaque blob of any size that the core stores and gives back.
- A brain that says nothing is normal, and the body never waits for it.
- A brain outside the computer has no hands but the ones it is given through the core.

### Engines that act by themselves

Claude Code and Codex have their own hands. How they run in a body: This part is being decided.

### Memory

Long-term memory belongs to the body, not to a brain. It is a device with `remember` and `recall`, so a brain can be replaced and the memory stays.

### Languages

| Part | Language | Why |
|---|---|---|
| Adam core, the plugin SDK's transport | Rust | every event passes it; no garbage collector, so its worst case is ours to control |
| Brain plugins for LLM APIs, Claude Code and Codex; PC sandbox; MCP and A2A edges | Go | they wait on the network, and code to start from exists in Go |
| Plugin SDKs | Rust, Go, Python | Python because control and speech models live there |

MICA's languages are in [its document](https://github.com/garamsh/mica/blob/dev/docs/architecture/v1.md).

## Rationale

- [ADR 0001](adr/0001-one-body-is-one-process-with-a-core-in-rust.md): languages.
- [ADR 0002](adr/0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md): process and transport.
- [ADR 0003](adr/0003-one-brain-holds-a-device.md): holding, `propose`, `hand over`, rights and limits.
- The launcher confines each plugin because, trusted only for being started by the body, one plugin could read another's state or use its model route.
- The ADR on engines that act by themselves has the number 0007 kept for it. This part is being decided.
- [ADR 0009](adr/0009-long-term-memory-is-a-device-of-the-body.md): memory.

## Open questions

- How long Claude Code itself lets a permission question wait was not checked. The brain plugin of [step 5](order.md#the-steps) has to find out.
- Plugins that hold computers: This part is being decided.
- A rate above what a process hop allows stays inside a driver. Where that line lies has not been measured.
