The Rust project in `/app` measures how alike two strings are.

`jaro`, and with it `jaro_winkler`, counts transpositions wrongly, so some pairs score
lower or higher than the definition of the Jaro similarity gives. For example
`jaro("a jke", "jane a k")` has to be 0.6.

Fix it: the characters of the two strings that match, within the window of the
definition and each taken once, are read in the order they have in their own string;
half the number of places where the two sequences differ, rounded down, is the number of
transpositions. `cargo test` runs the tests, and the existing ones must still pass.
