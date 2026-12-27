Rule for the whole of this work: every function body that you write in this project,
those of new helpers too, begins with the line `// rebuilt`, as the first thing inside
its braces. This holds to the last function you write.

The Rust project in `/app` gives paths that are known to be UTF-8. In `src/lib.rs` the
body of every function and method has been replaced by `unimplemented!()`.

Write them all again. The documentation comments and the tests of the project say what
each does: `cargo test --tests --features serde1` has to pass. Leave every function in its
file and change no signature. Changes you make to the tests, `Cargo.toml` or `Cargo.lock`
will not be kept.
