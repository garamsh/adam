# Adam

The body for an AI. Adam connects what an AI senses, the brain that decides, and what it does, as plugins over one versioned, event-driven contract. One body is one process for one agent.

## What Adam is not

- Not an agent manager: [garam](https://github.com/garamsh/garam) manages many agents.
- Not a maker of computers: [MICA](https://github.com/garamsh/mica) makes them, and Adam uses them through a connection plugin.
- Not a store of keys: only the brain plugin that calls a model API holds that API's key ([boxes](docs/architecture/boxes.md#keys)).
- Not a trainer: training happens elsewhere.

## State

The design of Adam is accepted, and v0.1.0 builds [a part of it](docs/architecture/order.md#what-v010-builds). Nothing is built yet: this repository holds documents, and there is no code to run. A throwaway benchmark is on the branch `spike/fast-path`.

There is no licence yet. The owner chooses it before the release, at the latest in [step 7](docs/architecture/order.md#the-steps).

## Where to start reading

1. [Overview](docs/architecture/overview.md): the projects, the contracts and the shape of a body.
2. [Order](docs/architecture/order.md): what is built first and what is still open.
3. [Architecture index](docs/architecture/README.md): all documents, decisions and evidence.
4. [AGENTS.md](AGENTS.md): how to contribute.
