#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
new=$(find src -name '*.rs' | LC_ALL=C sort | LC_ALL=C comm -23 - /tools/original.txt)
mark check src/adaptors/mod.rs src/adaptors/coalesce.rs src/adaptors/map.rs src/adaptors/multi_product.rs src/combinations.rs src/combinations_with_replacement.rs src/permutations.rs src/powerset.rs src/merge_join.rs src/kmerge_impl.rs src/groupbylazy.rs src/duplicates_impl.rs src/unique_impl.rs src/pad_tail.rs src/with_position.rs src/tee.rs src/multipeek_impl.rs src/peek_nth.rs src/zip_longest.rs src/grouping_map.rs src/format.rs src/lazy_buffer.rs src/exactly_one_err.rs $new
rm -rf tests .cargo build.rs rust-toolchain rust-toolchain.toml
cp -a /hidden/. /app/
# cargo rebuilds by modification time, and copied files can be older than the warm build.
find . -type f -exec touch {} +
CARGO_TARGET_DIR=/target timeout 700 cargo test --offline --tests
CHECK
echo "$reward" > /logs/verifier/reward.txt
