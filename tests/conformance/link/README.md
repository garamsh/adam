# adam-conformance-link

A suite of the [Link contract](../../../docs/architecture/link.md), played from outside, and stand-ins that show
that each check notices.
Built are the side with devices, the using side and the core. The suite plays the other end of the way, the core or the parts, and looks only at what the program says.

## How a program is started

As a plugin of today gets its sockets: on descriptor 3 the stream for its words, on descriptor 4 the one for the
urgent words, each word behind its length in four bytes. `--dir <folder>` follows its arguments, and is where it
may keep what has to outlive it. A check kills the program and starts it again in the same folder. This is how
the suite starts a program, and not yet how a core does.

## What a side with devices has to have

A device of the kind `never.seen/lamp/v1` ([lamp.proto](proto/never_seen/lamp.proto)), which nobody has seen. A
`glow` of it takes the time that its arguments say. Who gives the lamp may keep the memory of its actions or not,
as the contract allows both.

## What a using side has to do

It says in `Hello` that it holds a `never.seen/lamp/v1`, and does what an `asked` event of the lamp asks for: a
`glow` with those arguments. It keeps no memory with the core.

## The brain to try a body with

`fake brain` does what is said to it: `run <command>` on a computer, `say <words>`, and `glow <level> <ms>` for
the lamp above. A text of one line is answered with what came of it. The lines of a longer text are done in turn,
and `done` is then answered with one result for each line, `heard: <line>` for a line that is none of the three. A
cancel or a halt drops what has not ended. It has no model and needs no key, and reads no settings. It keeps its
state with the core, so a spec says `remembers: true` of it, and after a new start it goes on and does no line
twice. A `run` or a `glow` that is said before its device is there is answered that there is none, so wait for the
unit to be registered. It takes no `--broken`, and no check runs it.
[Run an agent on a PC](../../../docs/guide/run.md) uses it.

## A body with no box

**There is no wall in it, so it is for tests only.** Do not give it to a brain or a command that is not trusted.

`body --core <adam-core> --dir <folder>` runs the core of a release and is its launcher without boxes, so a host
can be tried where no privilege, systemd or bubblewrap is, as on an ordinary CI machine. The body's contract is
served on `<folder>/body.sock`; the spec is configured there as on any body.

- Each part is a process of this machine, and a command box is a process group.
- A folder of a box is its `source` on this machine, and `target` is not made. One with no `source` is
  `<folder>/files`.
- No key, secret or gateway is given, and `hosts`, memory and CPU limits and read-only folders hold nothing.
- Every unit that a part registers is allowed.
- When this process ends, however it ends, all that it started is killed. A new start on the same folder goes on
  with what the body remembers, and a command that ran then is reported as one whose end nobody saw.

## The fake model

`fake model --model-key <key>` is a model's API of Anthropic's shape on 127.0.0.1 over plain HTTP, for a body
whose brain asks a model. It prints its `127.0.0.1:<port>` and serves until it is ended. Each line
`run <script>` that a user said after its last answer is one call of the tool `run`, and each line
`call <tool> <arguments>`, with the arguments as one JSON object, one call of that tool. With neither it answers
`done`. After a call that failed it takes the newest such text only. The tests of a whole body use it.

## What a part that brings a kind has to do

`suite command` checks a part that brings the kind `command`, `suite files` one that brings `files`, and `suite tools` one that brings `tools`. The suite starts the part as a core does, with
[its four descriptors](../../../docs/architecture/link.md), and is its core and its launcher: commands run on the
machine that the suite runs on, as its user, in a folder of the check's own, with a second folder that is given to read. `--setting <name>=<value>` gives a
setting of the part, in which `{folder}` is that folder.

A part whose commands and files are on another machine is checked with `--folder-shell <program>`: the
program reads a script for `sh` from its standard input, runs it on that machine, writes what it writes and
ends with its status. The suite makes the folder of each check there at the same path, and reads and writes
its files and looks at its processes through it. A check that is a rule of a launcher's box is not run, and
is named as skipped.

`suite tools` brings its own tool server, and tells the part its address in the setting `url`, or in every setting
whose value holds `{server}`.

## What a core under test has to have

It is started with two ways, the streams of the first on the descriptors 3 and 4 and of the second on 5 and 6. It
names the part of the first `room` and of the second `mind`, joins the mind to all that the room gives, keeps a
memory for the mind, and lets the mind halt the body. It knows nothing of `never.seen/lamp/v1`: the room brings the package.

`suite core` checks it, and `fake core` is `adam-core-decide` over these ways with a disk that is only memory.
Nothing kills a core yet, since the fake keeps nothing over a kill.

## Faults that came back

A fault of one kind that was fixed in more than one part is a check here, so that a new part meets it without
anybody writing it again. The suite gives the program as little room for unread words as the system allows,
which is how it looks at a program whose words nobody reads.

## Calls

The archive `adam-conformance` of a release ships this program under the name `adam-conformance`.

| Call | What it is |
|---|---|
| `adam-conformance-link suite device -- <program>` | checks a side with devices. `--only <words>` runs the checks with these words in their name |
| `adam-conformance-link suite user -- <program>` | the same for a using side |
| `adam-conformance-link suite command -- <program>` | checks a part that brings the kind `command` |
| `adam-conformance-link suite files -- <program>` | the same for a part that brings the kind `files` |
| `adam-conformance-link suite tools -- <program>` | the same for a part that brings the kind `tools` |
| `adam-conformance-link fake device --dir <folder>` | a side with devices that keeps the contract. `--broken <how>` makes it break one rule; a name that it does not know is an error, whose text lists the ones it does |
| `adam-conformance-link fake user --dir <folder>` | the same for a using side |
| `adam-conformance-link fake brain` | the brain above |
| `adam-conformance-link fake model --model-key <key>` | the [fake model](#the-fake-model) |
| `adam-conformance-link body --core <adam-core> --dir <folder>` | a [body with no box](#a-body-with-no-box), for tests only |
| `adam-conformance-link kind` | writes the package of `never.seen/lamp/v1`, which a spec names under `kinds` |

## What is not looked at

Pieces of actions of the lamp, and a way that loses or changes bytes and its frames.
