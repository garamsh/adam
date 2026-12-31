# Run an agent on a PC

How a person runs one body on their own PC with a published release: a first one that needs no model and no key, and then one with a model.

It takes Linux on amd64 or arm64 with bubblewrap, systemd and glibc 2.39 or later, as Ubuntu 24.04, Debian 13, Fedora 44 and Arch have. macOS cannot run a body yet ([why](../architecture/computers.md#open-questions)).

## Get the programs

`<tag>` is a [tag of the repository](https://github.com/garamsh/adam/tags), such as `v0.1.0-dev.2`. For arm64 write `arm64` in place of `amd64`. Nothing here needs `sudo`.

```sh
mkdir -p ~/try-adam/adam ~/try-adam/conformance && cd ~/try-adam
curl --fail --remote-name-all https://dl.garam.sh/adam/<tag>/{SHA256SUMS,adam-<tag>-linux-amd64.tar.gz,adam-conformance-<tag>-linux-amd64.tar.gz}
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf adam-<tag>-linux-amd64.tar.gz --strip-components 1 -C adam
tar -xzf adam-conformance-<tag>-linux-amd64.tar.gz --strip-components 1 -C conformance
export PATH="$PWD/adam/bin:$PATH"
adam version
```

- The sums show that a download is whole. [Release](../architecture/release.md#how-it-is-published) says how to check who made it.
- `adam` finds the other programs beside it, so the folder can be anywhere.
- There are also a `.deb`, an `.rpm` and a package for Arch at the same address. On Ubuntu take the `.deb`: Ubuntu keeps other programs from making a box, and the `.deb` alone brings [what lets Adam make one](../architecture/release.md#what-a-release-holds).

## The first body

[`first-bot.yaml`](../example/first-bot.yaml) describes a body: which plugins it has and who hears whom. Its brain is a fake that does each line it is told, so it costs nothing. Its commands run in a box, which holds the folder `~/work/demo` and reaches no network.

Put the file into `~/try-adam`, make the folder and start the body:

```sh
mkdir -p ~/work/demo
adam run first-bot.yaml
```

It runs until it is stopped. In another terminal, with the same `PATH`:

```sh
adam say first 'run echo hello > /work/hello.txt; ls /work'
adam events first
```

The events end with what the brain said, `exit 0: hello.txt`, and the file is in `~/work/demo`. `adam events` goes on until Ctrl-C, and the next one goes on where it was.

| To | Do |
|---|---|
| see what it does | `adam status first` |
| stop all it does at once | `adam halt first`, and then `adam resume first <number>` with the number that it said |
| end it | `adam stop first`; `adam run` starts it where it was |
| see why something did not start | read the files in `~/.local/state/adam/first/logs/` |
| forget it | end it, and remove `~/.local/state/adam/first/` |

**Nobody is asked before a command runs.** What the spec gives an agent, it can change. So give it a folder made for it, and not your home folder.

## With a model

[`one-bot.yaml`](../example/one-bot.yaml) has the LLM brain in place of the fake one. It asks a model over the network, which **costs money** at the provider.

1. Write your API key into a file that only you can read.
2. Change the model and its prices to yours, and `max_cost_microusd` to what one task may cost. The brain speaks Anthropic's Messages API. Another address that speaks it is named with the setting [`base_url`](../architecture/brain.md#the-loop-and-the-log), and its host also in `box.hosts`.
3. Take out the plugin `web` and its route, unless you have a tool server.
4. Start it with `adam run one-bot.yaml --key model=<the file>`, and talk to `demo` as to `first`.

The key goes to the brain's process alone. [The spec as a file](../architecture/body-contract.md#the-spec-as-a-file) says what else a spec can hold, and [a plugin of your own](plugin.md) how to give the agent something new to do.
