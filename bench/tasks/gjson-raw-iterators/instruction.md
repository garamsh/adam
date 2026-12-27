The Go project in `/app` reads values out of JSON text.

`ForEach`, `All`, `Keys` and `Values` of a `Result` build a `Result` for every item,
which costs time when only the text is wanted. Add four methods to `Result` that hand out
the raw JSON text of keys and values, as it stands in the document, and decode nothing:

- `ForEachRaw(iter func(key, value string) bool)`
- `AllRaw() iter.Seq2[string, string]`
- `KeysRaw() iter.Seq[string]`
- `ValuesRaw() iter.Seq[string]`

A raw key keeps its quotes and escapes, and so does a raw string value. The items of an
array have the key `""`. A value that is neither object nor array is handed out once,
with the key `""`; a value that does not exist is not handed out at all. Iteration stops
when the function returns false or the loop is left. `go test ./...` runs the tests, and
the existing ones must still pass.
