# ADR 0022: A host attaches its devices as a connection, over two calls

> Status: accepted
> Date: 2026-12-29

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A person's microphone and speaker belong to the host: to a phone, a browser page or the command line, not to a thing that a plugin of the body can reach. [ADR 0008](0008-the-body-contract-is-grpc-with-an-event-stream.md) lets a host attach such a device and does not say how. With [ADR 0021](0021-an-output-that-flows-is-one-action-that-takes-pieces.md) speech is an action that takes pieces, so more than the sound has to cross the Body contract: the action, its checks, a cut-off that does not wait behind queued sound, and the way back for how far the output got.

### Options rejected

| Option | Why not |
|---|---|
| Messages of the Body contract's own for a host's devices | a second description of registration, actions, pieces, ends and halts, which has to be kept equal to the Plugin contract, and a second code in the core for each |
| A connection plugin that holds the host's device | the device is often on another machine than the body, and the system gives the microphone to the app that the person allowed, not to a program in a box |
| One call for all | the messages of a call wait for each other, so a cut-off arrives after the sound that it is to stop |
| The core runs the receiver's check for the host | what is late, void or repeated is only known behind the last link. A check before it lets through what goes old on the way |
| A media stream beside the contract, such as WebRTC | the core would see no pieces, so it could not refuse, count or stop them. It needs a way through networks that a body does not have yet |
| A host that attaches without a word in the spec | its devices would have no fixed name, no route and no statement of what is trusted, and the journal could not name them |
| A connection that outlives its calls and is taken up again | the core would have to keep what it could not deliver. An output does not go on after a loss, and what is left open is asked for when the host registers again, as with a plugin |

## Decision

1. **A host's devices come as a connection of the host.** The spec names it, with its trusted streams, its limit on being away and its reach, as for a connection plugin. The spec has to say the reach, because a spec that may leave it out could not be told later that it must not. It has no program and no box. Routes, names and the journal treat it as any other connection.
2. **Two calls carry the two sockets of a plugin.** `Attach` carries what the main socket carries, and `AttachHalts` what the halt socket carries, message for message. A random name that both calls give joins them. The host opens the second on a gRPC connection of its own.
3. **The host runs the receiver's check**, with Adam's SDK, right before the device. The core makes its own checks before it sends, as for a plugin.
4. **The devices are there while both calls are open.** When one ends, the connection is lost, as when a plugin dies. The host attaches again as a new attachment.
5. **A newer attachment takes the place of the older**, whose calls end with the reason. A host that was replaced does not attach again by itself.
6. **Attaching needs the right to configure**, because what a device says can be trusted input.

## Consequences

- The core has one way to work with devices. A brain cannot tell whether a device is a plugin's or a host's.
- What a kind's suite proves of a connection holds for a host that uses the same code. The suite of the core attaches a host's devices, and breaks its calls.
- A host needs an SDK of Adam, in Rust or Go. A page in a browser speaks no gRPC and needs a host between, as garam is.
- Sound is not compressed: 48 kB/s at 24 kHz and one channel. It is one message of the contract for each piece.
- A word of the host just before it closes both calls is still read when the core gets to it within 10 s: the SDK waits that long for the core to end its side. A host that exits earlier loses it.

## Signs the decision was wrong

- On a network that loses packets, sound stalls for longer than a listener bears, because the calls run over TCP.
- Hosts that cannot use an SDK attach, and pass on actions that their device should have refused.
- Hosts open both calls on one gRPC connection, and cut-offs come late.
