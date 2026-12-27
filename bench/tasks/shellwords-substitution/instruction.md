The Go project in `/app` splits a command line into words, as a shell does.

Two things go wrong around command substitution, on a `Parser` with `ParseBacktick` set:

- With `ParseComment` set as well, a `#` inside backticks or `$(...)` is taken as the start of
  a comment of the outer line. Parsing ``echo `# x` done`` must give `echo`, `done`.
- A substitution that prints nothing adds an empty word. ``echo `true` done $(true) ""``
  must give `echo`, `done` and one empty word, which is the `""` the user wrote.

Fix both. The existing tests must still pass.
