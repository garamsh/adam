The Rust project in `/app` is a date and time library.

Reversing the iterators of `NaiveDate::iter_days` and `iter_weeks` walks backwards from the
start, although their `len()` counts the dates after it:
`date.iter_days().take(10).rev()` yields dates before `date`.

Fix both iterators: each stands for the dates from its start up to the last one it reaches
going forward, and reversing gives those same dates in the opposite order, so that
`take(n).rev()` yields the first `n` dates backwards. Taking from the front and from the back
never yields a date twice, and `len()` counts what is left. Forward iteration yields what it
yields now. The existing tests must still pass, except where one expects the old backward walk.
