The TypeScript project in `/app` builds command-line programs.

A command with arguments and subcommands takes the first word without a dash for the
subcommand, even when that word is the value of a flag: with a string argument `name`,
`--name Citty build` looks for a subcommand `Citty`.

Fix it, in running a command and in `resolveSubCommand`: the word after a flag of a `string`
or `enum` argument of that command is its value, whether the flag is written by the name or
by an alias. A value given as `--name=Citty` takes no further word, and neither does a
`boolean` flag. The existing tests must still pass.
