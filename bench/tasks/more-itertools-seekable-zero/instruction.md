The Python project in `/app` is a library of iterator tools.

A `seekable` made with `maxlen=0`, which caches nothing, loses items when it is only looked
at: after `s = seekable([10, 20, 30], maxlen=0)` and `s.peek()`, `list(s)` gives `[20, 30]`.
Testing `bool(s)` loses an item the same way.

Fix it: peeking at such an object, or testing its truth, must not consume anything, and
repeated peeks give the same item. The existing tests must still pass.
