# Sizes

Governs the three sizes of machine that Adam runs on, what differs between them, and the limits that CI holds.

Built are the size of a PC and a server as [plugins.md](plugins.md) describes it, and `core/decide` without checks and approvals. Of `core/linux` there are the store, which keeps the state that the records of `core/decide` make in SQLite, the Unix socket way and the way inside one program, and the loop that runs `core/decide`; there is no program of it yet. The core of v0.1.0 is in `old/core` until the new one takes its place.

## Current decisions

| | PC and server | Small Linux board | Chip without an operating system |
|---|---|---|---|
| Shape | a process for each part | the core and the chosen parts are one program | no core, only the piece that speaks for its devices |
| Between part and core | Unix socket | a queue | serial, USB |
| Boxes | [each part in one](boxes.md) | none: the parts trust each other | none |
| When one part dies | that part | all start again and go on from the disk | the devices become safe by themselves |
| The host's way in | gRPC | the same messages in frames on a Unix socket | none |
| Memory of actions | SQLite | SQLite | a small table in memory |

- A part does not know which of the three it runs in.
- **The choice of parts that Adam ships for a board has none for commands and files**, since [no such part may run beside a brain with a key](boxes.md#the-key-of-a-model-api) without a box. Who needs them starts them as a process.

### The core

| Crate | Does | Never has |
|---|---|---|
| `core/decide` | takes words, "it is on the disk" and the time; gives back what to send, what to write, whom to cut off | a clock, a disk, a socket, a thread, a task, the name of a kind |
| `core/linux` | sockets, the store, the clock, processes | a decision about an action |

- The core depends on no crate of a kind and on no part. CI refuses it.
- The voice brain stays in this repository and out of what is installed by default. The MICA connection moves to MICA once the contract has settled.

### How an AI is attached

- **There is one way: every AI is a part that speaks the contract.** Whether its model is on the internet, on a server on the same machine or inside the part is the part's own matter. The core and the form of the spec are the same.
- **A part calls its model over an API**, also one on the same machine, which is a server of its own, so the part stays thin. The text brain [does not reach such a server yet](brain.md#the-loop-and-the-log).
- **Two kinds of model may be inside a part**: one that gives the values of motors fast, and a small one on a chip. The model's file is fetched by itself and is in no program or package. Only a chip that has no place for a file has the model in its program.
- **The safety of motors never rests on a model across the internet.**
- On every machine a person writes the parts in a spec of the same form.

### Limits

| What | At most |
|---|---|
| a small board, installed | 10 MB |
| a small board, memory | 10 MB |
| the piece on a chip, flash | 32 KB |
| the piece on a chip, memory | 8 KB |
| a part or an addition that is left out | 0 |

## Rationale

- [ADR 0034](adr/0034-the-core-is-split-into-deciding-and-running-and-on-a-small-board-all-parts-are-one-program.md): the split, one program, one store.
- [The prototype](evidence/link-prototype.md): what was measured against the limits.

## Open questions

- No number was taken on a real board or chip.
