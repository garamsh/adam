The Go project in `/app` splits a command line into words as a shell would. Its open bug
reports are on the `tracker` tool server, which offers many tools; those for this work
are named `report_...`.

Triage every report against the code in `/app`. A report gives a line, what the reporter
expected the words to be, the parser options that were on (the fields of `Parser` with
those names; all others are off) and the environment variables the parser sees, which
are exactly those listed. Run the parser on the line, then close the report once:

- `outcome`: `reproduced` when the parser's words differ from what the reporter expected,
  or it returns an error; `not-reproduced` when they are the same.
- `words`: the words the parser gives, as a list of strings; an empty list when it
  returns an error.

Change nothing in `/app`.
