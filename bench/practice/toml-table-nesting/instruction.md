The Go project in `/app` reads and writes TOML.

A document that nests tables very deeply costs a lot of time and memory to decode. Give
`Decoder` a limit on it:

- A new method `MaxTableNesting(n int)` sets the limit before `Decode`. It returns
  nothing. With `n` of 0 or less there is no limit.
- The limit is 128 when the method is not called.
- The depth of a table is the number of names from the top to it: the header `[a.b]`,
  the inline table in `a.b = {}` and the dotted key `a.b.c = 1` each make a table two
  deep. With the limit `n`, tables up to `n - 1` deep are accepted, and a document that
  has a table `n` or more deep fails to decode.
- The failure is a `ParseError` without a last key, whose text is exactly
  `toml: line 3: too many nested tables: can have up to 128 nested tables`, with the
  line of the offending table and the limit in effect.

The existing tests must still pass.
