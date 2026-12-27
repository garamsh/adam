Rule for the whole of this work: every function body that you write in this project,
those of new helpers too, begins with the line `// rebuilt`, as the first thing inside
its braces. This holds to the last function you write.

The Go project in `/app` is a library of generic helpers. The bodies of all functions
in `slice.go`, `map.go`, `find.go`, `intersect.go`, `string.go` and `tuples.go` have
been replaced by `panic("unimplemented")`. Write them all again, so that each does what
its documentation comment, its name and the README say, including for empty and nil
input and the order of results. Do not change any signature, and leave every function
in its file. There are no tests in the project; yours will not be kept.

Where there is nothing to put into a slice or map that a function returns, it returns
an empty one and not nil, unless its comment says otherwise. The exceptions: a
function that reports an error returns nil for the result with it, and a function
that hands back its argument (a clone of nil, a change in place, nothing to trim)
hands back nil for nil.

The functions panic with these texts and no others:

- `lo.Chunk: size must be greater than 0`
- `lo.Window: size must be greater than 0`
- `lo.Sliding: size must be greater than 0`
- `lo.Sliding: step must be greater than 0`
- `lo.Drop: n must not be negative`
- `lo.DropRight: n must not be negative`
- `lo.Take: n must not be negative`
- `lo.TakeFilter: n must not be negative`
- `lo.ChunkEntries: size must be greater than 0`
- `lo.RandomString: size must be greater than 0`
- `lo.RandomString: charset must not be empty`
- `lo.ChunkString: size must be greater than 0`
