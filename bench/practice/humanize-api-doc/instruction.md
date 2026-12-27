The Go project in `/app` formats numbers and sizes for people.

`API.md` is meant to list every exported function of the package `humanize` at the root
of the project, but it has fallen behind the code. Bring it in line: one line for each
exported function and no other, each written as a list item holding the signature as the
code has it, for example:

- `func Bytes(s uint64) string`

Leave out methods, types, variables and the packages in subfolders. Keep the headings
and the introduction. Change no other file.
