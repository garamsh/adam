The Go project in `/app` is a library for command-line programs.

Rename the type `ShellCompDirective` to `ShellCompletionDirective`, everywhere: its
declaration, every use in the code and its tests, and every mention in comments and
documentation. Keep no alias under the old name. Names that only contain the old one, such as
the constants like `ShellCompDirectiveError`, stay as they are. Leave change logs alone. The
tests must pass. Change nothing else, and leave no new files behind.
