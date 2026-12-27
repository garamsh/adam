# adam-conformance

The fakes of the contracts in `proto/`, as one program for every language and as a Rust library. A fake keeps a contract and does little else, so that a part can be built before the part beside it. The suites check a real part against the same contracts.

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

## A body to try

`tests/body.rs` configures a fake body with all three plugins, says a text to it and reads the events. It is the shortest example of the Body contract here.

## Suites

| Call | The program under test |
|---|---|
| `suite core -- <program>` | a core. Its rules for single messages are in [cases/core.json](cases/README.md). It gets `--dir <body>` and finds the launcher at `launcher.sock` there |
| `suite launcher -- <program>` | a launcher. It gets `--dir <body>`, and `--key` as above |
| `suite brain -- <program>` | a brain that does the lines of a text in order; one that asks a model gets a fake model that answers so |
| `suite command -- <program>` | a connection with a device of the kind `command` |
| `suite files -- <program>` | the same for `files` |
| `suite tools -- <program>` | the same for `tools`, on a server that has the first four tools of the fake one |

- `--setting <name>=<value>` goes into the plugin's settings. `{folder}` stands for the folder of the check.
- `--command-box yes` gives the folder as a command box, for a connection that opens boxes at the launcher. A check that needs it is `skipped` without it.
- `--folder-shell <program>` is for `command` and `files` when their folder is not on this machine. The suite then makes, writes, reads and removes everything in the folder through this program alone: it gives it a script for `sh` on the standard input, and takes its standard output and its exit status. It is called without arguments, and what runs the script needs `sh`, `cat`, `ln`, `mkdir` and `rm`.
- `--model <provider>/<name>` is the one model that `brain` puts into the brain's settings, `anthropic/suite-model` unless said otherwise.
- `--model-key <key>` is the key that `brain` gives for that model, on descriptor 6, instead of its own made-up one. Never a real one: it stands on the command line. A check fails when the key is in what the brain writes, says or prints. Every other plugin finds an empty file there.
- `--only <words>` runs the checks with these words in their name.

## What the suites do not show

They look at the contracts. That a box closes, that a door lets only its hosts through, and that a gateway puts in the right secret, the tests of the launcher have to show with a real box.
