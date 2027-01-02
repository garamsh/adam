# Adam

The body for an AI. Adam connects what an AI senses, the brain that decides, and what it does, as plugins over one versioned, event-driven contract. One body is one process for one agent.

## What Adam is not

- Not an agent manager: [garam](https://github.com/garamsh/garam) manages many agents.
- Not a maker of computers: [MICA](https://github.com/garamsh/mica) makes them, and Adam uses them through a connection plugin.
- Not a store of keys: only the brain plugin that calls a model API holds that API's key ([boxes](docs/architecture/boxes.md#keys)).
- Not a trainer: training happens elsewhere.

## State

The design of Adam is accepted, and v0.1.0 builds [a part of it](docs/architecture/order.md#what-v010-builds). Its first release, v0.1.0, runs one body on a PC with Linux or in a cluster. The contracts are defined in [`contract/proto/`](contract/proto), and the SDKs for plugins are in [`sdk/rust`](sdk/rust) and [`sdk/go`](sdk/go). The beta names of the contracts of v0.1.0 do not break within v0.1, and the next version designs the contracts anew and may drop them, so [pin the exact release](docs/architecture/compatibility.md#how-the-contracts-change). A throwaway benchmark is on the branch `spike/fast-path`.

The repository is public and has no licence: all rights are reserved. The owner decided this.

The next version, v0.2.0, replaces the contract of the parts and begins every body anew: [what to do](docs/guide/upgrade.md).

## Use it

- [Run an agent on a PC](docs/guide/run.md): get the programs and run a first body, with no key.
- [Write and attach a plugin](docs/guide/plugin.md): a tool of your own, from the source to the first call.
- [`packaging/deploy/`](packaging/deploy): an example of a body in a cluster.

## Where to start reading

1. [Overview](docs/architecture/overview.md): the projects, the contracts and the shape of a body.
2. [Order](docs/architecture/order.md): what is built first and what is still open.
3. [Architecture index](docs/architecture/README.md): all documents, decisions and evidence.
4. [AGENTS.md](AGENTS.md): how to contribute.
