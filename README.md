# Adam

The body for an AI. Adam connects what an AI senses, the brain that decides, and what it does, as plugins over one versioned, event-driven contract. The computers it uses are separate: [MICA](https://github.com/garamsh/mica) is one.

The v1.0.0 architecture is being designed. There is no code to run yet.

## Conventions

- [AGENTS.md](AGENTS.md) says where to start and who may change what.
- [docs/convention/](docs/convention/README.md) holds the rules every change follows.
- [docs/architecture/](docs/architecture/README.md) indexes the responsibility documents and decisions.

`make ci` runs every check; it needs Docker. `lefthook install` runs the checks before each push.
