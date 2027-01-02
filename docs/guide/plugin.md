# Write and attach a plugin

How a person writes a plugin of their own, one that rolls a die and remembers what it rolled, and attaches it to a body.

It begins where [Run an agent on a PC](run.md) ends: `~/try-adam` holds the programs, and `adam` is on the `PATH`. It takes [Go](https://go.dev/doc/install), at the version that `go.mod` names or later.

This guide is for a part of v0.1. For the next version see [Move from v0.1 to v0.2](upgrade.md).

## What a plugin is

- A program that the launcher starts in a box. It gets two sockets to the core and what the spec says for it, and never listens anywhere.
- A **connection** joins something to the body as devices. A **brain** decides. This one is a connection.
- Each device is of a kind, which says what actions it takes. The kinds that come with Adam are in [`contract/proto/adam`](../../contract/proto/adam). For something that is called with arguments and answers, take `tools`: every brain that uses tools can call it, and nothing has to be added to the brain.
- The SDK does the framing, the greeting, the answers to the core's pings and the check of each action: [`sdk/go`](../../sdk/go) for Go and [`sdk/rust`](../../sdk/rust) for Rust. A plugin in another language speaks [the contract](../../contract/proto/adam/plugin/v1beta1/plugin.proto) itself.

## Build it

Put [`main.go`](../example/dice/main.go) and [`bot.yaml`](../example/dice/bot.yaml) into `~/try-adam/dice`. `$tag` is that of the release you run, as in [Get the programs](run.md#get-the-programs), and `adam version` says it too.

```sh
cd ~/try-adam/dice
go mod init example.com/dice
go get github.com/garamsh/adam@$tag
go mod tidy
go build -o dice .
```

## What it says of itself

There is no manifest file. A plugin says who it is when it runs, and [`main.go`](../example/dice/main.go) does so in this order:

1. `Hello`: its name and version, that it is a connection, and the kinds it speaks.
2. `RegisterUnit`: its devices. This one has one device of the kind `tools`.
3. The list of its tools: `roll`, which does something, and `rolls`, which only reads. Each has a description and a JSON schema for its arguments, and the brain gives both to its model as they are.

## Check it

`adam-conformance` starts the program without a body and plays the core's part, the honest one and the one that has to be refused:

```sh
../conformance/adam-conformance suite tools --setting 'file={folder}/rolls' --call 'roll {"sides":6}' -- ./dice
```

Each line says `ok` or `skipped`. `skipped` is what needs a slow or a failing tool. [Its README](../../tests/conformance/README.md#suites) has the suites for the other kinds and for a brain.

## Attach it

[`bot.yaml`](../example/dice/bot.yaml) has this entry for it:

| Field | Says |
|---|---|
| `program.path` | which program. A path without a `/` is one that came with Adam, so your own begins with `./` |
| `settings` | what the plugin reads from `inherited.Info`. The names are the plugin's own. A secret does not go there: [its value stands in no spec](../architecture/body-contract.md#the-spec-as-a-file) |
| `box` | what it finds in its box beside the machine's `/usr` and an empty `/tmp`: here one folder. `sockets` are named so too, and `hosts`, which it reaches [through a gateway](../architecture/boxes.md#boxes-and-their-door). Without `hosts` it has no network |
| `routes` | which brain gets its devices |

```sh
mkdir -p ~/work/dice
adam run bot.yaml
```

In another terminal:

```sh
adam say dice 'call roll {"sides":6}'
adam say dice 'call rolls {}'
adam events dice
```

The brain says `answer: rolled` and a number, and then every number so far, which is also in `~/work/dice/rolls.txt`. To give the tools to an agent with a model, put the same entry under `plugins`, and the same route with that agent's brain, into its spec, and make the path of the program one that fits there: in `~/try-adam/one-bot.yaml` it is `./dice/dice`.

End the body in the other terminal:

```sh
adam stop dice
```

- What the plugin writes to its standard error is in `~/.local/state/adam/dice/logs/dice.log`. Started by hand it ends at once with `descriptor 3 was not inherited`.
- After a change, build it, end the body and start it again: `adam run` takes the digest of the program anew.

## What to keep to in your own

[`main.go`](../example/dice/main.go) shows each of these at its place.

| The core says | The plugin |
|---|---|
| an action | does it once for each repeat key, and reports one end |
| a halt or a release | stops what the kind says, within 3 s, and answers `HaltDone` |
| "what became of this?" | says what it knows, and "unknown" of what it does not |
| "forget these" | lets go of their ends |
| "erase these" | ends what runs under keys that begin so, deletes all that it kept of them, and answers `ActionsErased` |

- **Nothing slow in the loop that calls `Next`.** The core takes a plugin that does not answer for 8 s as hung, ends it and starts it again. Slow work goes into a goroutine that a cancel and a halt can stop, as in [`internal/tools`](../../internal/tools).
- **Say where it acts.** `reach` is "in the box" for this one, whose folder the spec put there. A plugin whose actions reach another machine or the world says "elsewhere".

A device that no kind fits gets [a kind of its own](../architecture/devices.md#kinds), which comes with the body's spec.
