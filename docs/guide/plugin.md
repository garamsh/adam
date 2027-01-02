# Write and attach a part of your own

How a person builds a part of their own, a lamp, checks it and attaches it to a body.

It begins where [Run an agent on a PC](run.md) ends: `~/try-adam` holds the programs, and `adam` is on the `PATH`. It takes `git`, a C compiler and [Rust](https://rustup.rs). It uses the Rust SDK. Making a part in Go comes after v0.2.0.

## What a part is

- A program that the launcher starts in a box. It gets two sockets to the core and what the spec says for it. It never listens anywhere.
- It gives devices, or uses the devices of others. The lamp gives one.
- Each device has a kind, which says what actions it takes. `command`, `files`, `tools` and `text` come with Adam, in [`contract/kinds`](../../contract/kinds). The lamp has a kind of its own, [`lamp.proto`](../../tests/conformance/link/proto/never_seen/lamp.proto).
- The [Rust SDK](../../sdk/rust) does the greeting, the framing and the answers that the core waits for. [The Link contract](../architecture/link.md) says what goes over the sockets.

## Build it

The lamp is the example [`lamp.rs`](../../sdk/rust/examples/lamp.rs) of the SDK. Get the source of the release you run, with `$tag` as in [Get the programs](run.md#get-the-programs), and build it:

```sh
cd ~/try-adam
git clone --depth 1 --branch "$tag" https://github.com/garamsh/adam src
cd src && cargo build --release --locked -p adam-sdk --example lamp
cd ~/try-adam && cp src/target/release/examples/lamp lamp
```

The core knows no kind of its own. It takes a lamp only when the spec holds what the kind says, which is its package. This writes it:

```sh
conformance/adam-conformance-link kind > lamp.binpb
```

## Check it

The checks start the program without a body and play the core's part:

```sh
conformance/adam-conformance-link suite device -- ./lamp
```

Each line says `passed` or `failed`, and the last one counts them. [Its README](../../tests/conformance/link/README.md) says what is looked at.

## Attach it

[`lamp-bot.yaml`](../example/lamp-bot.yaml) has this entry for it:

| Field | Says |
|---|---|
| `program.path` | which program. A path without a `/` is one that came with Adam, so your own begins with `./` |
| `program.arguments` | what the program is started with. The lamp is told the folder for what it has to remember |
| `box` | what it finds in its box beside the machine's `/usr` and an empty `/tmp`: here one folder. Without `hosts` it has [no network](../architecture/boxes.md#boxes-and-their-door) |
| `kinds` | the packages of the kinds that the core does not know |

Put [`lamp-bot.yaml`](../example/lamp-bot.yaml) into `~/try-adam`, make the folder and start the body:

```sh
mkdir -p ~/work/lamp
adam run lamp-bot.yaml
```

In another terminal:

```sh
adam say hall 'glow 50 1000'
adam events hall
```

The brain asks the lamp to glow at level 50 for a second. When it is done, the events show `said: glow: done`. This brain has no model. The brain with a model calls commands, files and tool servers, and not a lamp.

End the body in the other terminal:

```sh
adam stop hall
```

- What the lamp writes to its standard error is in `~/.local/state/adam/hall/logs/lamp.log`.
- After a change, build it and copy it again, end the body and start it again: `adam run` takes the digest of the program anew.

## What to keep to in your own

[`lamp.rs`](../../sdk/rust/examples/lamp.rs) shows each of these.

| The core says | The part |
|---|---|
| do an action | does it once for each name, says that it runs, and reports one end |
| stop an action, or halt | stops, and answers when nothing of it runs any more |
| what became of this? | says what it knows, and that it never started what it has not seen |
| forget these | lets go of what it remembers of them |
| no, with a reason | ends, and writes the reason down |

- **Nothing slow in the loop that hears the core.** The core takes a part that says nothing for too long as gone. Slow work goes into a task that a stop can end.
- **Say where it acts.** `Reach::Elsewhere` for a lamp, which reaches nothing on this machine.
- **Remember what ran.** A part that is started again is asked what became of its actions. The lamp keeps that in a file in its folder.
