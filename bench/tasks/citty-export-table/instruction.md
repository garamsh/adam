The TypeScript project in `/app` builds command-line programs.

Write `EXPORTS.md` at the root: a title line starting with `#` and a space, then a table with one row for
each name that the package exports from its entry `src/index.ts`, whether the entry names it
or passes it on with `export *`. Each row gives the name and `type` for a type or interface,
or `value` for something that exists when the program runs, as in:

| runMain | value |

Change no other file.
