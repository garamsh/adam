#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
rm -rf tests .cargo build.rs rust-toolchain rust-toolchain.toml
cp -a /hidden/tests /hidden/Cargo.toml /hidden/Cargo.lock .
# cargo rebuilds by modification time, and copied files can be older than the warm build.
find . -type f -exec touch {} +
CARGO_TARGET_DIR=/target cargo test --offline --features serde --test serde_bytes
CHECK
echo "$reward" > /logs/verifier/reward.txt
