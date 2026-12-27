The Python project in `/app` formats numbers, sizes and times for people.

`naturalsize` picks the unit before it rounds, so a size just under a unit comes out as a
thousand of the unit below: `naturalsize(999999)` gives `1000.0 kB`.

Fix it: when the rounded number reaches the base (1000, or 1024 for the binary and GNU
styles) and there is a larger unit, use that unit, so that `naturalsize(999999)` is `1.0 MB`
and `naturalsize(1024**2 - 1, binary=True)` is `1.0 MiB`. This holds for every unit and every
style. The existing tests must still pass.
