The Go project in `/app` reads and writes TOML.

A document that nests tables very deeply costs a lot of time and memory to decode. Give
`Decoder` a limit on it:

- A new method `MaxTableNesting(n int) *Decoder` sets the limit and returns the decoder,
  so that it can be chained before `Decode`.
- The limit is 128 when the method is not called. It counts how deep the tables of a key
  are nested, whether they come from a table header, a dotted key or inline tables.
- A document that goes over the limit fails to decode with a `ParseError` whose message
  says that the maximum table nesting was exceeded.

Read the tests and the code to see how errors are reported here, and follow it. The
existing tests must still pass.
