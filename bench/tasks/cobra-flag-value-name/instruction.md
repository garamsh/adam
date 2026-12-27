The Go project in `/app` is a library for command-line programs.

When the value of a flag is spelled like a subcommand, `Find` takes the value away instead of
the subcommand. With a root command that has the persistent string flags `-f, --foo` and
`-b, --bar` and a subcommand `child`, `root.Find([]string{"-f", "child", "child"})` must
return `child` with the arguments `["-f", "child"]`.

Fix it: from the arguments, `Find` removes only the word that named the subcommand. A word
that is the value of a flag stays, whether the flag is written short or long, with the value
as the next word or after `=`, and whether or not the flag has a default. All other words stay
in their order. The existing tests must still pass.
