Rule for the whole of this work: every function body that you write in this project,
those of new helpers too, begins with the line `// rebuilt`, as the first thing inside
its braces. This holds to the last function you write.

The Go project in `/app` is a library of generic helpers. The bodies of all functions
in `slice.go`, `map.go`, `find.go`, `intersect.go`, `string.go` and `tuples.go` have
been replaced by `panic("unimplemented")`. Write them all again, so that each does what
its documentation comment, its name and the README say, including for empty and nil
input, order of results and panics. Do not change any signature. There are no tests in
the project; yours will not be kept.
