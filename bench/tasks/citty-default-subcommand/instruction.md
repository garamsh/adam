The TypeScript project in `/app` builds command-line programs.

Add a default subcommand: a command definition may name one of its `subCommands` in
`default`, a string or something that resolves to one, as other properties do.

- When the command is run and no subcommand is named among the arguments, the default one is
  run with all of the arguments, so that its flags work without its name. A named subcommand
  is run as before.
- A command that has both `default` and `run` is an error when the default would be taken,
  whose message contains `Cannot specify both 'run' and 'default'`.
- A `default` that names no subcommand is an error whose message reads
  `Default sub command <name> not found in subCommands`.

The existing tests must still pass.
