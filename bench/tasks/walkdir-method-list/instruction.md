The Rust project in `/app` walks directory trees.

Write `METHODS.md` at the root: a title line starting with `#` and a space, then one list item for each
public method that the types `WalkDir`, `DirEntry` and `IntoIter` declare in their own `impl`
blocks, and for nothing else: not what a trait implementation gives them, and no private
method. Each item is the type and the method in backticks, as in:

- `WalkDir::new`

Change no other file.
