# Adam

The body for an AI. Adam connects what an AI senses, the brain that decides, and what it does. Each of these is a program of its own, and they talk to one core over one contract. One body serves one agent.

## What Adam is not

- Not an agent manager: [garam](https://github.com/garamsh/garam) manages many agents.
- Not a maker of computers: [MICA](https://github.com/garamsh/mica) makes them, and Adam uses them through a connection plugin.
- Not a store of keys: only the brain plugin that calls a model API holds that API's key ([boxes](docs/architecture/boxes.md#keys)).
- Not a trainer: training happens elsewhere.

## State

Adam runs one body on a PC with Linux, or in a cluster. A body has a core, a brain and parts. The brain can ask a model, or, to try things out, do each line it is told. The parts run commands and work with files, call a tool server, or are your own.

The contracts are in [`contract/`](contract). A part is written with the Rust SDK in [`sdk/rust`](sdk/rust). Names of contracts that end in `alpha` or `beta` can still change, so [pin the exact release](docs/architecture/compatibility.md#how-the-contracts-change).

Not there yet: a brain that speaks with its voice, writing a part in Go, and approving an action before it runs. A throwaway benchmark is on the branch `spike/fast-path`.

The repository is public and has no licence: all rights are reserved. The owner decided this.

The next version, v0.2.0, replaces the contract of the parts and begins every body anew: [what to do](docs/guide/upgrade.md).

## Use it

- [Run an agent on a PC](docs/guide/run.md): get the programs and run a first body, with no model and no key.
- [Write and attach a part of your own](docs/guide/plugin.md): from the source to the first action.
- [`packaging/deploy/`](packaging/deploy): an example of a body in a cluster.

## Where to start reading

1. [Overview](docs/architecture/overview.md): the projects, the contracts and the shape of a body.
2. [Order](docs/architecture/order.md): what is built first and what is still open.
3. [Architecture index](docs/architecture/README.md): all documents, decisions and evidence.
4. [AGENTS.md](AGENTS.md): how to contribute.
