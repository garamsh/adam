The Rust project in `/app` finds executables, like the `which` command.

`which_in` and the other functions that take a current directory use it only for a name
that holds a path separator. A relative entry of the given search path, such as `tools`,
`./tools`, `../tools` or an empty entry, is looked up from the process's own current
directory and not from the one the caller passed.

Fix it: relative entries of the search path are resolved against the given current
directory. Entries with a root and entries that start with `~` keep their meaning, and on
Windows so do drive-relative (`C:tools`) and root-relative (`\tools`) entries. The empty
entry keeps being skipped on Windows. The existing tests must still pass.
