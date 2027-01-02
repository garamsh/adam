# adam-conformance-link

A suite of the [Link contract](../../../docs/architecture/link.md), played from outside, and stand-ins that show
that each check notices. The suites of the contracts of today are one folder up, and stay as they are.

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

`fake brain` does each line that is said to it: `run <command>` on a computer, `say <words>`, and
`glow <level> <ms>` for the lamp above. It has no model and needs no key. It keeps its state with the core, so a
spec says `remembers: true` of it. It takes no `--broken`, and no check runs it.
[Run an agent on a PC](../../../docs/guide/run.md) uses it.

## What a core under test has to have

It is started with two ways, the streams of the first on the descriptors 3 and 4 and of the second on 5 and 6. It
names the part of the first `room` and of the second `mind`, joins the mind to all that the room gives, and lets
the mind halt the body. It knows nothing of `never.seen/lamp/v1`: the room brings the package.

`suite core` checks it, and `fake core` is `adam-core-decide` over these ways with a disk that is only memory.
Nothing kills a core yet, since the fake keeps nothing over a kill.

## Faults that came back

A fault of one kind that was fixed in more than one part is a check here, so that a new part meets it without
anybody writing it again. The suite gives the program as little room for unread words as the system allows,
which is how it looks at a program whose words nobody reads.

## Calls

| Call | What it is |
|---|---|
| `adam-conformance-link suite device -- <program>` | checks a side with devices. `--only <words>` runs the checks with these words in their name |
| `adam-conformance-link suite user -- <program>` | the same for a using side |
| `adam-conformance-link fake device --dir <folder>` | a side with devices that keeps the contract. `--broken <how>` makes it break one rule; a name that it does not know is an error, whose text lists the ones it does |
| `adam-conformance-link fake user --dir <folder>` | the same for a using side |
| `adam-conformance-link fake brain` | the brain above |
| `adam-conformance-link kind` | writes the package of `never.seen/lamp/v1`, which a spec names under `kinds` |

## What is not looked at

Pieces of actions, a way that loses or changes bytes and its frames, and parts that bring a kind.
