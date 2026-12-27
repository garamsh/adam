#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
if grep -rInw VersionReq . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*'; then exit 1; fi
# The new name is left out, and no other name at all is not a failure.
{ grep -rIohwE '\w*VersionReq\w+|\w+VersionReq\w*' . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' || true; } | { grep -vx VersionRequirement || true; } | LC_ALL=C sort -u | diff /hidden.names -

rm -rf tests .cargo build.rs rust-toolchain rust-toolchain.toml
cp -a /hidden/tests /hidden/Cargo.toml /hidden/Cargo.lock /hidden/build.rs .
# cargo rebuilds by modification time, and copied files can be older than the warm build.
find . -type f -exec touch {} +
CARGO_TARGET_DIR=/target cargo test --offline 
CHECK
echo "$reward" > /logs/verifier/reward.txt
