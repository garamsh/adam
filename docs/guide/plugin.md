# Write and attach a plugin

How a person writes a plugin of their own, a tool that rolls a die, and attaches it to a body.

It begins where [Run an agent on a PC](run.md) ends: `~/try-adam` holds the programs, and `adam` is on the `PATH`. It takes [Go](https://go.dev/doc/install), at the version that `go.mod` names or later.

## What a plugin is

- A program that the launcher starts in a box. It gets two sockets to the core and what the spec says for it, and never listens anywhere.
- A **connection** joins something to the body as devices. A **brain** decides. This one is a connection.
- Each device is of a kind, which says what actions it takes. The kinds that come with Adam are in [`proto/adam`](../../proto/adam). For something that is called with arguments and answers, take `tools`: every brain that uses tools can call it, and nothing has to be added to the brain.
- The SDK does the framing, the greeting, the answers to the core's pings and the check of each action: [`pkg/sdk`](../../pkg/sdk) for Go and [`crates/adam-sdk`](../../crates/adam-sdk) for Rust. A plugin in another language speaks [the contract](../../proto/adam/plugin/v1alpha1/plugin.proto) itself.

## Build it

Put [`main.go`](../example/dice/main.go) and [`bot.yaml`](../example/dice/bot.yaml) into `~/try-adam/dice`. `<tag>` is that of the release you run, which `adam version` says.

```sh
cd ~/try-adam/dice
go mod init example.com/dice
go get github.com/garamsh/adam@<tag>
go mod tidy
go build -o dice .
```

## Attach it

`bot.yaml` names the program in `program.path`. A path without a `/` is a program that came with Adam, so your own begins with `./`. The route gives its devices to the brain.

```sh
adam run bot.yaml
```

In another terminal:

```sh
adam say dice 'call roll {"sides":6}'
adam events dice
```

The brain says `answer: rolled` and a number. To give the tool to an agent with a model, put the same entry under `plugins`, and the same route, into its spec.

- What the plugin writes to its standard error is in `~/.local/state/adam/dice/logs/dice.log`. Started by hand it ends at once with `descriptor 3 was not inherited`.
- After a change, build it, end the body and start it again: `adam run` takes the digest of the program anew.
- Its box holds the machine's `/usr`, an empty `/tmp` and no network. What else it needs, the spec names under `box`: `folders`, `sockets`, and `hosts`, which it reaches [through a gateway](../architecture/boxes.md#boxes-and-their-door).

## What to keep to in your own

[`main.go`](../example/dice/main.go) shows each of these at its place.

| The core says | The plugin |
|---|---|
| an action | does it once for each repeat key, and reports one end |
| a halt or a release | stops what the kind says, within 3 s, and answers `HaltDone` |
| "what became of this?" | says what it knows, and "unknown" of what it does not |
| "forget these" | lets go of their ends |

- **Nothing slow in the loop that calls `Next`.** The core takes a plugin that does not answer for 8 s as hung, ends it and starts it again. Slow work goes into a goroutine that a cancel and a halt can stop, as in [`internal/tools`](../../internal/tools).
- **Say where it acts.** `reach` is "in the box" for a die. A plugin whose actions reach another machine or the world says "elsewhere".
- **Check it.** For the kinds `command`, `files`, `speaker` and `microphone`, and for a brain, `adam-conformance suite` runs a program against the contract. [Its README](../../crates/adam-conformance/README.md#suites) says how. The suite for `tools` needs a server with the tools of the fake one.

A device that no kind fits gets [a kind of its own](../architecture/devices.md#kinds), which comes with the body's spec.
