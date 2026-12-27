#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
rm -rf tests
cp -a /hidden/tests tests
CARGO_TARGET_DIR=/target cargo test --offline --features in_memory
CHECK
echo "$reward" > /logs/verifier/reward.txt
