# ADR 0026: A picture stays in shared memory and is lent by the core, one at a time to each reader

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A picture of 1920x1080 pixels has 8 MB. [ADR 0002](0002-a-plugin-is-a-process-speaking-protobuf-over-a-unix-socket.md) decided that it goes by reference, in a pool of slots that is handed over once. Left open was who counts the readers, when a slot may be written again, what follows when a pool is replaced, and what a reader costs the others that hangs or dies.

The core stands between the connection that draws and the brain that reads, and knows no kind. It also hands a device from one brain to another while both run, and keeps the newest state of each device for a brain that starts.

MICA has the same pools in its session, one for each lease, with a number of readers that the client states ([`session.proto`](https://github.com/garamsh/mica/blob/3ea63555b4dd10ce2a9aed075a6b90457cf8a27c/lib/computerapi/proto/mica/computer/v1alpha1/session.proto)).

### Options rejected

| Option | Why not |
|---|---|
| The connection counts who reads, and each brain gives its slots back to it | it would have to know the brains, their deaths and the hand over, which the core alone knows |
| A count of readers in the shared memory itself | the reader would need to write there, and a count that a dead reader left behind stays: in the [measurements](../evidence/fast-path.md) three slots of three were lost |
| A reader may hold as many slots as it likes | then no number of slots is enough, and one slow brain stops the picture for all |
| The newest picture is sent at once to a reader that still holds one | it lies in the socket and is old when it is read, and its slot is lost to the writer for as long |
| The core hands on the connection's own number of a pool | two connections give the same number |
| The slot is a part of the kind `monitor` | the core could not take a slot back without knowing the kind |
| A new descriptor for each picture | 6.7 ms in the [measurements](../evidence/fast-path.md) against 13 µs |
| What changed since the picture before is in the event, as MICA says it | the core leaves pictures out, so the one before is not the one that the reader saw. The core would have to join areas, and so to know the kind |
| A rule in `kind.proto` that names the stream that actions are decided from | it would change the digest of every common kind. A device that others are seen on has one stream |

## Decision

1. **An event can name a slot.** Any stream of the class state can use it, and the core looks at no kind for it. Streams of the other classes cannot, since what waits of them would hold slots without an end.
2. **A pool belongs to one stream of one device** and goes from the connection to the core, and from the core to the brain that reads it, before the first event in it. The descriptor comes with the first byte of the message. The core gives pools numbers of its own.
3. **The core looks at the memory once, for all readers.** It has to be sealed against a new size and against new writers, and to be as long as it says. So no reader dies of a connection that cuts the memory short, and no brain writes into what another reads.
4. **Each reader holds one slot of a stream at a time.** It gets the next event when it has given the slot back, and that event is the newest. An event that still waits in the core for a reader is replaced by a newer one.
5. **The core holds the newest event itself**, for the next reader. So a pool needs a slot for each reader, one for the newest and one to write in: **the readers and two**. The core states the number of readers when it answers the registration. It is 1 in this release, since one brain holds a device and no [checker](0005-a-checker-stands-on-a-route-and-no-check-is-required-of-every-action.md) stands on a route yet.
6. **A slot goes back to the connection when nobody holds it**: not the core as the newest, and no reader. What a reader held that has ended comes back without its doing. When a connection finds no slot free, it leaves pictures out and draws the newest once there is one. It never waits.
7. **A reader that hangs costs its one slot and no more**, until the core has ended it. After a hand over the brain before may still hold one. The next brain then gets its pictures all the same, each after the one before it was given back.
8. **A pool is replaced, never changed.** With a new size the connection opens a new pool, and the older one is closed by that. No slot of a closed pool is told as free, since nothing is written there any more. A reader goes on with the slot it holds, and the memory goes with the last one who maps it.
9. **A host has no pools.** It is reached by gRPC, which carries no descriptor. Its pictures are bytes in the event, of at most 9 MiB.
10. **An action is stale when what it was decided from is of an earlier generation.** The receiver's check in the SDK refuses it, with a reason of its own. The generation goes up with a new size, with a wake, and when a person takes the devices or gives them back. Time alone makes nothing stale: a model may think for as long as it needs. Whether a part of a picture has changed since is the device's to say, which has the pixels.
11. **A person who has a device is a reason of its own too.** The connection tells the SDK, which refuses every action until the person lets go. The brain reads in the state of the pointer and of the keyboard when that is.

### Where Adam's kinds and MICA's devices differ

| MICA | Adam | Because |
|---|---|---|
| the client states its readers, and a new number makes a new pool | the core states them at the registration | the connection that asks MICA does not know them. A later release that changes the number registers anew |
| `Resize` of a monitor | no action | no brain asks for it yet |
| `damage` and `skipped` of a frame | nothing | see above; a gap shows in the sequence number |
| formats XRGB8888 and H.264 | XRGB8888 | H.264 needs each picture after the one before, and is no state |
| one message for all actions of a device | one for each action type | a kind says for each type whether it needs a picture and whether it is safe to repeat |
| `Type`, `Press` and `Release` of a key never need an observation | they do not either, but one that is named is held to | a brain that types into what had the focus can say so |

What is left is renaming: slots, positions in pixels of the picture that the action names, evdev codes, wheels in 120ths, text beside a key, and a generation that goes up at the same moments.

## Consequences

- The MICA connection can hand MICA's own descriptor on, and gives a slot back to MICA when the core says it is free. It asks MICA for a pool of one reader more than the core states, since to MICA the core's newest picture is one that is read.
- The plugin sockets carry open files in both directions now, each bound to one message.
- A brain reads a picture without a copy and has to give it back. The SDK does so when the picture is dropped.
- The SDK in Go reads no pools yet. A brain in Go that names the kind `monitor` needs that first.
- A memory that is shared with a GPU as a dma-buf cannot have the seal and does not pass.

## Signs the decision was wrong

- Brains copy each picture to keep two for a comparison, and that costs more than a second slot would.
- Checkers on a route, each a reader, make pools so large that memory runs short.
- A connection leaves out pictures although its reader is fast.
- Devices without MICA's seals, such as a camera, have to be copied as a rule.
