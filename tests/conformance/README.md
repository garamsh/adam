# adam-conformance

The fakes of the contracts in `contract/proto/`, as one program for every language and as a Rust library. A fake keeps a contract and does little else, so that a part can be built before the part beside it. The suites check a real part against the same contracts.

`cargo build -p adam-conformance` makes `target/debug/adam-conformance`. Called without arguments it prints its usage.

## Fakes

| Call | What it is |
|---|---|
| `fake body --dir <folder>` | the core and the launcher in one process. The Body contract is served on `<folder>/body.sock` |
| `fake core --dir <folder>` | the core alone. It looks for a launcher at `<folder>/launcher.sock` |
| `fake launcher --dir <folder>` | the launcher alone. `--key <name>=<descriptor>` gives it a key |
| `fake plugin brain` | does each line of a text as a step: `run`, `read`, `write`, `call`, `play`, `click`, `say`. With the setting `model_url` it asks a model there for them |
| `fake plugin computer` | `command` and `files` on the folder of the setting `folder` |
| `fake plugin speaker` | plays `play` in real time, and writes what is heard to the file of the setting `heard` |
| `fake plugin microphone` | hears the file of the setting `sound` once, from its registration on, and silence after it |
| `fake plugin screen` | a `monitor` of one color, with a `pointer` and a `keyboard`. It writes what comes in to the file of the setting `came`, and lets happen what it reads in the file of the setting `happens` |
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
| `suite core -- <program>` | a core. Its rules for single messages are in [cases/core.json](cases/README.md). It gets `--dir <body>` and finds the launcher at `launcher.sock` there. The suite is also a host that attaches devices |
| `suite launcher -- <program>` | a launcher. It gets `--dir <body>`, and `--key` as above |
| `suite launcher-v1beta2 -- <program>` | a launcher of `adam.launcher.v1beta2`, which hands a plugin `adam.start.v1alpha1.Start`. The same checks, given and asked the same way |
| `suite brain -- <program>` | a brain that does the lines of a text in order; one that asks a model gets a [fake model](#the-fake-model-of-the-suite-brain) that answers so |
| `suite command -- <program>` | a connection with a device of the kind `command` |
| `suite files -- <program>` | the same for `files` |
| `suite speaker -- <program>` | the same for `speaker`. What is heard has to stand in `{folder}/heard`, one play after another, without the silence between |
| `suite microphone -- <program>` | the same for `microphone`, which hears the samples of `{folder}/sound` once |
| `suite monitor`, `suite pointer`, `suite keyboard -- <program>` | the same for a connection that has all three kinds. What its computer has to show is [below](#what-a-computer-shows-to-the-suites-of-a-screen) |
| `suite tools -- <program>` | the same for `tools`, on a server that has the first four tools of the fake one, or any with `--call` |

- `--setting <name>=<value>` goes into the plugin's settings. `{folder}` stands for the folder of the check, and `{model}` for the URL of the fake model of the check, which `brain` alone has.
- `--command-box yes` gives the folder as a command box, for a connection that opens boxes at the launcher. A check that needs it is `skipped` without it.
- `--folder-shell <program>` is for `command` and `files` when their folder is not on this machine. The suite then makes, writes, reads and removes everything in the folder through this program alone: it gives it a script for `sh` on the standard input, and takes its standard output and its exit status. It is called without arguments, and what runs the script needs `sh`, `cat`, `ln`, `mkdir` and `rm`.
- `--model <provider>/<name>` is the one model that `brain` puts into the brain's settings, `anthropic/suite-model` unless said otherwise.
- `--model-key <key>` is the key that `brain` gives for that model, on descriptor 6, instead of its own made-up one. Never a real one: it stands on the command line. A check fails when the key is in what the brain writes, says or prints. Every other plugin finds an empty file there.
- `--call '<tool> <JSON object>'` is for `tools` on a server with tools of its own: a call that it answers without an error, and that may run many times. The checks of slow, failing and cancelled calls are `skipped` with it, and the others cannot see whether a call that was refused reached the tool.
- `--only <words>` runs the checks with these words in their name.

## What a computer shows to the suites of a screen

Its monitor shows one color, but for the pointer itself, and another one after each click and each text that comes in.

- What comes in has to stand in `{folder}/came`, a line for each: `down <button> at <x> <y>`, `up <button> at <x> <y>`, `scroll <horizontal> <vertical> at <x> <y>`, `key <code> down`, `key <code> up`, and `text <JSON string>`, where a text may come in parts.
- The check adds lines to `{folder}/happens`, and each has to happen once: `paint` is another color, `size <width> <height>` a new size of the monitor, and `person comes` and `person goes` a person who takes the devices and lets go of them.

## The fake model of the suite `brain`

It listens on 127.0.0.1, speaks Anthropic's Messages API, streamed, over TLS, and is named `model.test`. The brain's box has one way to a network, the endpoint `gateway`, which leads to it and nowhere else: a brain that asks for another place is refused there, and fails the check of that rule. The fake launcher closes no box, so a connection that does not go through `gateway` is not seen.

A brain says that it asks a model by a setting of its own with `{model}` as the value, such as `--setting base_url={model}`; it then speaks to that URL through `gateway`, which leads the name to the fake model. The URL is `https`, and the certificate is of an authority made for the run, which the fake launcher names to the plugin in `SSL_CERT_FILE`: a brain trusts it as any authority of the machine, by a library that reads that variable. Without one the checks of the model are `skipped`, and every other check still refuses it a way to any other place.

The model calls the tool `run` with `{"command": <script>}` for each line `run <script>` it was told, and any tool for each line `call <tool> <arguments>` with the arguments as a JSON object. `adam-conformance fake model --model-key <made-up key>` serves it alone, over plain HTTP, and prints where it listens. With `--authority <file>` it speaks TLS as `model.test`, and the file gets the certificate of the authority. The checks of the suite make it go wrong: a stream that breaks off, a 429, a 500 and a 529, and an answer that stops at `max_tokens`.

## What the suites do not show

They look at the contracts. That a box closes, that a door lets only its hosts through, and that a gateway puts in the right secret, the tests of the launcher have to show with a real box.
