The Go project in `/app` is a flag parsing library.

A count flag (made with `Count` or `CountP`) loses its value when it is given something
that is not a number: after `-v -v` followed by `--verbose=abc`, parsing reports an error
as it should, but the count has become 0.

Fix it: a value that cannot be parsed must be reported as an error and must leave the
count as it was. The existing tests must still pass.
