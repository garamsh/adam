The shell project in `/app` is a test runner for Bash.

Write `OPTIONS.md` at the root: a title line starting with `#` and a space, then a table with one row for
each option that the argument loop of `libexec/bats-core/bats` takes: one row for each
branch, with all its spellings separated by a comma and a space, and `yes` or `no` for
whether the option takes a value. For example:

| -f, --filter | yes |

Leave out `--`, and the branches that a comment there calls a no-op or meant for internal use
only. Change no other file.
