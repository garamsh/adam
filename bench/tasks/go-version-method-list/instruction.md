The Go project in `/app` parses and compares version numbers.

Write `METHODS.md` at the root: a title line starting with `#` and a space, then one list item for each
exported method of the type `Version`, whichever file declares it, and for nothing else. Each
item is the method's line from the code without the opening brace, in backticks, as in:

- `func (v *Version) Compare(other *Version) int`

Change no other file.
