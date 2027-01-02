# Run an agent on a PC

How a person runs one body on their own PC with a published release: first one that needs no model and no key, and then one with a model. [A test](../../tests/guide/guide_test.go) runs the commands as they stand here, one after another.

This page is for v0.2.0 and later. For an earlier release, read this page at its tag.

## What the PC needs

| | |
|---|---|
| Linux on amd64 or arm64 | Ubuntu 24.04, Debian 13, Fedora 44 and Arch are tried. macOS cannot run a body yet ([why](../architecture/computers.md#open-questions)) |
| glibc 2.39 or later | `ldd --version` says which one is there |
| bubblewrap and systemd | the packages of Adam bring them. Adam makes its boxes with them |
| a login of your own | Adam does not run as root. The limits of a box need the systemd that a login starts for its user |

## Get the programs

Change the first line to the release you want, a [tag of the repository](https://github.com/garamsh/adam/tags), and to `arm64` if that is your PC. `version` is the tag without its `v` and with `~` for its `-`.

```sh
tag=v0.2.0 version=0.2.0 arch=amd64
mkdir -p ~/try-adam/conformance && cd ~/try-adam
curl --fail --remote-name-all "https://dl.garam.sh/adam/$tag/"{SHA256SUMS,adam-conformance-$tag-linux-$arch.tar.gz}
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf adam-conformance-$tag-linux-$arch.tar.gz --strip-components 1 -C conformance
```

The second file holds the brain that the first body uses and the checks for [a part of your own](plugin.md). The sums show that a download is whole, not who made it, since they lie beside the files, and the packages carry no signature that your package manager checks. To check who made them, before you install, do what [Release](../architecture/release.md#how-it-is-published) says, with cosign or `gh`.

Adam itself comes as a package for your system. Take one of these four.

### Ubuntu 24.04 or Debian 13

```sh
package=adam_${version}_$arch.deb
curl --fail --remote-name "https://dl.garam.sh/adam/$tag/$package"
sha256sum --check --ignore-missing SHA256SUMS
sudo apt-get install "./$package"
```

### Fedora 44

```sh
package=adam-$version-1.$(uname -m).rpm
curl --fail --remote-name "https://dl.garam.sh/adam/$tag/$package"
sha256sum --check --ignore-missing SHA256SUMS
sudo dnf install "./$package"
```

### Arch

```sh
package=adam-$(echo "$version" | tr -d '~')-1-$(uname -m).pkg.tar.zst
curl --fail --remote-name "https://dl.garam.sh/adam/$tag/$package"
sha256sum --check --ignore-missing SHA256SUMS
sudo pacman -U "./$package"
```

### Without a package

It needs no `sudo`, and bubblewrap has to be there already. Not for Ubuntu: Ubuntu keeps programs that it does not know from making a box, and only the `.deb` brings [what lets Adam make one](../architecture/release.md#what-a-release-holds).

```sh
package=adam-$tag-linux-$arch.tar.gz
curl --fail --remote-name "https://dl.garam.sh/adam/$tag/$package"
sha256sum --check --ignore-missing SHA256SUMS
mkdir -p adam && tar -xzf "$package" --strip-components 1 -C adam
export PATH="$HOME/try-adam/adam/bin:$PATH"
```

Give the last line in every new terminal too. `adam` finds the other programs beside it, so the folder can be anywhere.

## The first body

[`first-bot.yaml`](../example/first-bot.yaml) is the spec of a body. A body is one agent with its parts. Each part is a program, listed under `plugins`:

- `brain` decides. Here it has no model: it does each line it is told, so it costs nothing.
- `desk` runs commands in a box. The box holds the folder `~/work/demo` and reaches no network.
- `user` is how the brain says something back to you.

`host` says which part hears what you say (`to`), which one speaks to you (`from`), and whose words count as orders (`trusted_sources`).

Put [`first-bot.yaml`](../example/first-bot.yaml) into `~/try-adam`, make the folder and start the body:

```sh
adam version
mkdir -p ~/work/demo
adam run first-bot.yaml
```

It runs until it is stopped. In another terminal:

```sh
adam say first 'run echo hello > /work/hello.txt; ls /work'
adam events first
```

The events show each step: your line, the command that started on `desk`, its end, and then what the brain said, `said: exit 0: hello.txt`. The file is in `~/work/demo`. `adam events` goes on until Ctrl-C, and the next one goes on where it was. `adam status first` says whether the body is halted and whether it is idle.

The brain with no model knows `run <command>` and `say <words>`.

**Nobody is asked before a command runs.** What the spec gives an agent, it can change. So give it a folder made for it, and not your home folder.

## Stop it and start it again

To stop all that the agent does at once and keep the body there, `adam halt first`. It says the command that lets the agent go on.

To end the body, in the other terminal:

```sh
adam stop first
```

`adam run` ends with it. The same `adam run first-bot.yaml` starts the body where it was. What it has to know for that is in `~/.local/state/adam/first/`, and its log files are in `logs/` there.

## With a model

[`one-bot.yaml`](../example/one-bot.yaml) has a brain with a model in place of the one without. It asks a model over the network, which **costs money** at the provider. Put [`one-bot.yaml`](../example/one-bot.yaml) into `~/try-adam`, and make a file for your API key that only you can read:

```sh
install -m 600 /dev/null model.key
```

1. Write the key into `model.key` with an editor, on one line. As an argument of a command it would stay in the history of your shell.
2. In `one-bot.yaml` change the model and its prices to yours, and `max_cost_microusd` to what one task may cost, in millionths of a dollar. The brain speaks Anthropic's Messages API. Another address that speaks it is named with the setting [`base_url`](../architecture/brain.md#the-loop-and-the-log), and its host also in `box.hosts` of `llm`.
3. Take out the plugin `web`, unless you have a tool server.

Start it with the key's file. `model` is what the spec calls the key:

```sh
adam run one-bot.yaml --key model=model.key
```

In another terminal, talk to it as before:

```sh
adam say demo 'Write a haiku into /work/haiku.txt.'
adam events demo
```

End it in the other terminal too:

```sh
adam stop demo
```

The key goes to the brain's process alone, and the spec does not hold it. [The spec as a file](../architecture/body-contract.md#the-spec-as-a-file) says what else a spec can hold, and [a part of your own](plugin.md) how to give a body something new to do.

## Skills

From the release after v0.2.0. A skill is a text that says how a piece of work is done. Each is a file `<name>/SKILL.md` under one folder, with `name` and `description` in its front matter, and `description` says when to use it. Give the folder to the bot with one more part:

```yaml
  - name: guide
    program: {path: adam-skills}
    box:
      folders:
        - {source: ~/work/skills, target: /skills}
    settings: {folder: /skills}
    trusted: [guide.skills]
```

The model follows what these texts say, so `trusted` is for a folder that only you write: none that a `command_box` of the spec holds as writable, and none inside one. Without that line the bot is given none of them.

A tool server that answers `list_skills` and `read_skill` can be the source in place of the folder. The settings are then `{server: {url: https://skills.example/mcp}}`, where `server` also takes `key`, `call_timeout_ms` and `retry_most_ms` as a connection to a tool server does, and its host is also in `box.hosts` of `guide`. Write `trusted` only for a server on which no bot writes skills.

## When it does not work

A command says on its last line what is wrong. `adam run` shows the last line of a program of its own that ends, and starts it again until it stays.

| It says | It means |
|---|---|
| `no program bwrap in …` | Install the package `bubblewrap` |
| `this machine lets /usr/bin/bwrap make no box: …` | The system keeps bubblewrap from it. On Ubuntu install the `.deb`. Elsewhere name a bubblewrap that may, with `adam run --bwrap <path>` |
| `/usr/bin/bwrap is too old: …` | The system is older than those [above](#what-the-pc-needs) |
| `the launcher does not run as root` | Start `adam` as yourself, without `sudo` |
| ``version `GLIBC_…' not found`` | The system's glibc is older than 2.39 |
| `the spec names keys or secrets that were not given; add --key model=<file>` | Start it with that option, as [above](#with-a-model) |
| `first runs already; ...` | It runs in another terminal. `adam stop first` ends it |
| `the key was refused (status 401)`, in the events | The provider does not take what is in `model.key` |
| `no control groups: …`, in `logs/launcher.log` | Boxes are made without limits, and one with a memory limit does not start. The user has no systemd of its own here, as after `su` or in a container. Log in as that user, on the screen or by ssh |

## Take it all away

End every body with `adam stop`, take the package away with `sudo apt-get remove adam`, `sudo dnf remove adam` or `sudo pacman -R adam`, and then remove the two folders. `-f` is for the copies of the programs that Adam keeps, which are write-protected:

```sh
cd && rm -rf ~/try-adam ~/.local/state/adam
```

What the agents made is yours and stays, here in `~/work`.
