# adam-conformance

The fakes of the contracts in `proto/`, as one program for every language and as a Rust library. A fake keeps a contract and does little else, so that a part can be built before the part beside it. Of the conformance suites only the one of the core is here.

`cargo build -p adam-conformance` makes `target/debug/adam-conformance`. Called without arguments it prints its usage.

## Fakes

| Call | What it is |
|---|---|
| `fake body --dir <folder>` | the core and the launcher in one process. The Body contract is served on `<folder>/body.sock` |
| `fake core --dir <folder>` | the core alone. It looks for a launcher at `<folder>/launcher.sock` |
| `fake launcher --dir <folder>` | the launcher alone. `--key <name>=<descriptor>` gives it a key |
| `fake plugin brain` | does each line of a text as a step: `run`, `read`, `write`, `call`, `say` |
| `fake plugin computer` | `command` and `files` on the folder of the setting `folder` |
| `fake plugin tools` | a tool server with `echo`, `count`, `fail`, `slow` and `broken` |

A `fake plugin` is started by a launcher, not by hand: name this program and those arguments in the body's spec.

- `--broken <how>` makes a fake break one rule, so that a test can be shown to notice. A name that the fake does not know is an error, whose text lists the ones it does.
- `--parent-fd <descriptor>` ties a body, a core or a launcher to the process that started it: when nothing holds the other end any more, the fake ends as after a `SIGTERM`.
- A computer with an endpoint `boxes` in its spec is a unit of the launcher. It takes its folders from there and refuses what is outside them, and writes in a read-only one.
- What a fake starts gets the descriptors that its contract names and no other, whatever this process was given open.

**The fake launcher closes no box.** Programs run as the caller with the caller's rights, and folders stand where their `source` says. It is for tests only.

## Cases of the core

`suite core -- <program> [<argument>]...` starts a core for each case in [cases/core.json](cases/README.md) and says what it made of it. The program gets `--dir <folder>` behind its arguments, as `fake core` does. `--only <part>` runs the checks that have this in their name. The exit status is 0 when all passed.

## A body to try

`tests/body.rs` configures a fake body with all three plugins, says a text to it and reads the events. It is the shortest example of the Body contract here.
