The TypeScript project in `/app` builds command-line programs.

Let subcommands have aliases: `meta.alias` of a command, a string or a list of strings.

- Running a command and `resolveSubCommand` find a subcommand by its key or by one of its
  aliases, at every level. A key wins over an alias of another subcommand.
- A name that is neither is still the `Unknown command` error.
- The usage text lists such a subcommand under its key and aliases, joined by a comma and a
  space, for example `install, i, add`.

The existing tests must still pass.
