# adam-conformance-link

A suite of the [Link contract](../../../docs/architecture/link.md), played from outside, and stand-ins that show
that each check notices. The suites of the contracts of today are one folder up, and stay as they are.

Built is the side with devices. The suite plays the core, and looks only at what the program says.

## How a program is started

As a plugin of today gets its sockets: on descriptor 3 the stream for its words, on descriptor 4 the one for the
urgent words, each word behind its length in four bytes. `--dir <folder>` follows its arguments, and is where it
may keep what has to outlive it. A check kills the program and starts it again in the same folder. This is how
the suite starts a program, and not yet how a core does.

## What the program has to have

A device of the kind `never.seen/lamp/v1` ([lamp.proto](proto/never_seen/lamp.proto)), which nobody has seen. A
`glow` of it takes the time that its arguments say. Who gives the lamp may keep the memory of its actions or not,
as the contract allows both.

## Calls

| Call | What it is |
|---|---|
| `adam-conformance-link suite device -- <program>` | checks a side with devices. `--only <words>` runs the checks with these words in their name |
| `adam-conformance-link fake device --dir <folder>` | a side with devices that keeps the contract. `--broken <how>` makes it break one rule; a name that it does not know is an error, whose text lists the ones it does |

## What is not looked at

Pieces of actions, a way that loses or changes bytes and its frames, and parts that bring a kind.
