The Rust project in `/app` walks directory trees.

With `follow_links(true)`, a symbolic link that leads to a directory above the root of the
walk is not seen as a loop: the walk goes through everything above the root, which for a link
to `/` is the whole file system, before it notices.

Fix it: a link that resolves to any directory containing the root is reported as a loop, an
error at the link's path whose `loop_ancestor()` is set, and nothing is walked through it. A
link to a directory outside the root that does not contain the root is followed as before.
The existing tests must still pass.
