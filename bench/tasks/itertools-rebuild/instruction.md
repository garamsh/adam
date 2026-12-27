Rule for the whole of this work: every function body that you write in this project,
those of new helpers too, begins with the line `// rebuilt`, as the first thing inside
its braces. This holds to the last function you write.

The Rust project in `/app` adds adaptors and methods to iterators. In the files named
below the body of every function and method has been replaced by `unimplemented!()`.

- `src/adaptors/mod.rs`
- `src/adaptors/coalesce.rs`
- `src/adaptors/map.rs`
- `src/adaptors/multi_product.rs`
- `src/combinations.rs`
- `src/combinations_with_replacement.rs`
- `src/permutations.rs`
- `src/powerset.rs`
- `src/merge_join.rs`
- `src/kmerge_impl.rs`
- `src/groupbylazy.rs`
- `src/duplicates_impl.rs`
- `src/unique_impl.rs`
- `src/pad_tail.rs`
- `src/with_position.rs`
- `src/tee.rs`
- `src/multipeek_impl.rs`
- `src/peek_nth.rs`
- `src/zip_longest.rs`
- `src/grouping_map.rs`
- `src/format.rs`
- `src/lazy_buffer.rs`
- `src/exactly_one_err.rs`

Write them all again. The documentation comments and the tests of the project say what
each does: `cargo test --tests` has to pass. Leave every function in its file and change
no signature. Changes you make to the tests, `Cargo.toml` or `Cargo.lock` will not be
kept.
