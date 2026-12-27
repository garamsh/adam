#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
new=$(find src -name '*.rs' | LC_ALL=C sort | LC_ALL=C comm -23 - /tools/original.txt)
mark check src/lib.rs $new
rm -rf tests .cargo build.rs rust-toolchain rust-toolchain.toml
cp -a /hidden/. /app/
# cargo rebuilds by modification time, and copied files can be older than the warm build.
find . -type f -exec touch {} +
CARGO_TARGET_DIR=/target timeout 700 cargo test --offline --tests --features serde1
CHECK
echo "$reward" > /logs/verifier/reward.txt
