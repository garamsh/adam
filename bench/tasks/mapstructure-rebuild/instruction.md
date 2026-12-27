Rule for the whole of this work: every function body that you write in this project,
those of new helpers too, begins with the line `// rebuilt`, as the first thing inside
its braces. This holds to the last function you write.

The Go project in `/app` decodes generic maps into structs and back. The bodies of all
functions in `mapstructure.go`, `decode_hooks.go` and `errors.go` have been replaced by
`panic("unimplemented")`.

Write them all again. The documentation comments, the README and the tests of the project
say what each does: `go test ./...` has to pass. Leave every function in its file and
change no signature. Changes you make to the tests will not be kept.
