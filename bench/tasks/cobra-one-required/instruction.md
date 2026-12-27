The Go project in `/app` is a library for command-line programs. It can require flags to be
set together, or forbid it.

Add groups of which at least one flag must be set: `(*Command).MarkFlagsOneRequired(names
...string)`, used like `MarkFlagsRequiredTogether`, on the command's own or inherited flags.

- Running a command with none of a group's flags set fails with the error
  `at least one of the flags in the group [a b] is required`, naming the flags as they were
  given to the method, separated by spaces.
- Where several such groups fail, the first in the sorted order of those names is reported.
  These groups are checked after the required-together groups and before the mutually
  exclusive ones.
- A group counts only on a command that has all of its flags, as the other groups do.
- In shell completion, while none of a group's flags is set, all of them are suggested in the
  way required flags are; once one is set, they are not suggested for that reason.

The existing tests must still pass.
