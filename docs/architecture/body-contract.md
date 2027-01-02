# Body contract

Governs the outer contract of Adam, between a host (garam or any other) and one body, and the adapters at that edge.

**Not all of this is in the core that ships.** `core/linux` does not yet answer `Attach` or `AttachHalts`, and a spec of it has no `routes`, roles or `host_connections` ([the spec as a file](#the-spec-as-a-file)). The text below on those says what v0.1.0 does. This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The messages are defined in `contract/proto/`. Of what speaks them, the command line, a caller of this contract, the core, which serves it on a PC's socket (not over a network), the SDKs' side of a host that [attaches devices](#attaching-a-device), and the fake core in `tests/conformance` are built.

## Current decisions

- The contract is gRPC with an event stream. A push with a cursor replaces the long polls that garam uses today.
- A host can:
  - give the body its spec: plugins and kind packages by digest, connections, which units are [contained](core.md#lasting-actions) and their identities, which streams are trusted, routes and their checkers, [seats](plugins.md#seats), limits, the models a brain may call and the name of its [key](boxes.md#the-key-of-a-model-api), never the key, and whether an [organisation's limit](boxes.md#an-organisations-limit-on-internet-access) on internet access is on;
  - `say`: text or data with its source (person, garam, web). It is accepted once it is [on the disk](core.md#inputs-and-the-brains-state), and a repeat under the same key is one input;
  - [attach a device](#attaching-a-device) of the host's own, such as a person's microphone, speaker or camera, as devices of the [common kinds](devices.md#kinds);
  - subscribe to events from a cursor;
  - `halt` and `resume`;
  - have a brain [forget its conversation](core.md#forgetting-a-conversation);
  - answer an [`ask`](core.md#asking-a-person);
  - read status and take a checkpoint.
- **A body has one conversation**, which is what its folder holds. A host with several opens a body on the folder of each, and runs several bodies for what is to go on at the same time. So no call names a conversation ([ADR 0035](adr/0035-a-body-has-one-conversation-and-the-part-that-calls-the-model-does-nothing-else.md)).
- Every caller is authenticated: by the peer identity of a socket that is in no box, or by a token or a client certificate over a network. No box can reach the contract.
- The rights are separate: read events, `say`, answer an `ask`, configure, `resume`, forget. Whoever has any of them may `halt` or `cancel`. Attaching a device, taking a checkpoint and changing the spec need the right to configure. **The right to configure is the right to use every key the launcher holds**: whoever has it can bind a secret to a host of their own, or start a program of their own as the brain. So it is given only to whom those keys could be given.
- An answer to an `ask` records who gave it.
- A yes for a write token goes to the host, which tells [sluice](boxes.md#a-yes-for-a-write-token); it does not pass this contract.
- garam sends work as input, and reads speech, results and the [use](boxes.md#the-key-of-a-model-api) a brain reports as events.
- **Why an input got no answer is a value too.** The report that names the input has it, and so has the event that a brain waits for its model's API. The LLM brain [sets it](brain.md#why-there-is-no-answer). A host that does not know a value, or finds none, shows the words.
- Every call can be sent again without harm, so a caller that got no answer sends it again. That is why `resume` names the [halt](core.md#stop) it ends, and why a changed spec can name the revision it replaces.
- A changed spec starts again only what it changed. Where only the brain of a connection is another one, the connection is [handed over](plugins.md#seats) and goes on.
- The spec crosses the contract as bytes, so that the core sees a field it does not know and refuses it.
- Whoever started the body asks for its status every 5 s. The core answers from its own loop, so one that gives no answer for 15 s hangs and is started again. The status also says whether the [launcher](plugins.md#launcher) answers.
- **`Configure` does not wait for the units.** It can return before a connection's unit is registered. A caller whose first input needs the tools calls `Say` only after `GetStatus` lists the unit as `registered`, or a unit event says so.
- **`Forget` says which units are left.** A host may tell its person that a chat is deleted when the answer names none. Until then it calls again under the same key, which deletes nothing that was said since. The command line does this as `adam forget`.
- MCP, A2A and ACP are adapters at this edge, never the inside.
- The contract has one server, Adam's core. This is an exception to the rule of two production implementations. In its place v0.1.0 has two independent production callers (the command line and garam), a fake server that passes the conformance suite, and a suite that is black-box. MICA's Computer contract has the same exception.

### Attaching a device

**A host's devices are a connection like a plugin's, without a program.** The spec names it under `host_connections`, with the same fields for trust, being away and reach. It has to say the reach. A route joins it to a brain. The core refuses an attachment that the spec does not name.

- Two calls carry what a plugin's two sockets carry, message for message: `Attach` the actions, pieces, reports and streams, `AttachHalts` the halts, releases and cut-offs. The same random name in both joins them.
- The host opens `AttachHalts` on a gRPC connection of its own, so that a cut-off does not wait behind queued sound.
- **The host runs the [receiver's check](devices.md#kinds)**, with Adam's SDK, right before the device. A session of the SDK works on an attachment as it does in a plugin.
- The devices are there while both calls are open. When one ends, the connection is [lost](failure.md) as when a plugin dies: an output that flows to it is cut off, and the host attaches again as a new attachment, in which it is asked for what was left open.
- A change of the spec's own kinds ends every attachment, as it ends every connection plugin: what the core knows of their devices is by the kinds of before.
- A newer attachment of the same connection takes the place of the older. The call that ends says why, and a host that was replaced does not attach again by itself.

### The spec as a file

A person writes the spec as a YAML file. It is the message `Spec` of `contract/proto/adam/body/v1beta1/spec.proto` and nothing else, so the file and garam cannot come to differ, and no field is described twice.

- One YAML 1.2 document, read by the rules of protobuf's JSON form: the names of the fields as in the `.proto`, enums by their names, a field that is left out as its zero value. A name that is not known or is there twice is refused, and so are anchors, aliases and tags.
- **Whoever reads the file fills in what a machine knows better**, before it gives the spec to the core. On a PC that is the command line:

| In the file | In the message |
|---|---|
| `program.path` without a `/`, such as `adam-brain-llm` | the program of that name that came with Adam, in the folder `../libexec/adam/` beside that of the command line |
| `program.digest` left out | the SHA-256 of the file at that path, taken each time the file is read |
| `program.digest` as `sha256:` and 64 hexadecimal digits | those bytes. A file that has another digest is refused by the launcher |
| `package` of a kind as a path | the bytes of that file |
| a path of the machine that begins with `~/` | below the person's home folder |
| another path of the machine that is not absolute | below the folder the spec is in |

- **The command line reads the file at each start of the body** and gives the spec to the core. After an update of Adam the digests in the core's own copy are those of the old programs, so until then the launcher refuses the plugins.
- Paths of the machine are `program.path`, `package`, and `source` of a folder or a socket. An empty `source` stays empty. Every other value goes over as it stands.
- A host in Go takes the package of a common kind from `github.com/garamsh/adam/contract/kinds`, which holds the same files as the command line: `kinds.Package("files.v1beta2")` is the `package` of one of the spec's `kinds`.
- The file holds the names of keys and secrets. Their values are given to the command line apart from it.
- The core judges the spec. The reader refuses only what it cannot turn into the message, and shows the core's refusal as it came.

A whole bot with a model, commands, files and a tool server is in [example/one-bot.yaml](../example/one-bot.yaml), which [the test of the guide](../../tests/guide/guide_test.go) runs. In short:

```yaml
name: demo
plugins:
  - name: desk
    program: {path: adam-sandbox}
    command_box:
      folders:
        - {source: ~/work/demo, target: /work, writable: true}
      hosts: ["git.example.com:443", "nas.home.arpa:443"]
      private_hosts: ["nas.home.arpa:443"]  # in a private network; any other host is reached at public addresses alone
      secrets:
        - {name: git, hosts: ["git.example.com:443"], placeholder: ADAM-PLACEHOLDER-GIT}
  - name: llm
    program: {path: adam-brain-llm}
    box: {hosts: ["api.example.com:443"]}
    remembers: true
    key: model
    settings:
      instructions: You work on the project in /work.
      models:
        - {provider: example, name: example-model, window_tokens: 200000, max_answer_tokens: 32000}
  - name: user
    program: {path: adam-host}
host: {to: llm, from: user, trusted_sources: [person]}
```

- A part that `remembers` has its state kept by the core. `host.to` is the part that hears what is said to the body, `host.from` the one whose texts the host reads, and `trusted_sources` are those whose words may be orders.
- What a part uses is all that the others give, unless one of them says `uses` ([why](link.md#what-a-part-says-of-itself)).

## Rationale

- [ADR 0008](adr/0008-the-body-contract-is-grpc-with-an-event-stream.md): the choice and the rejected options.
- A form of its own for the file was rejected: it would need a second description of every field and a translation that can be wrong. TOML was rejected because lists of nested tables, which plugins and routes are, are hard to read in it.
- [ADR 0022](adr/0022-a-host-attaches-its-devices-as-a-connection-over-two-calls.md): how a host attaches a device, and why its check is the host's. A realtime voice model needs the person's microphone and speaker, which belong to no connected thing.

## Open questions

None.
