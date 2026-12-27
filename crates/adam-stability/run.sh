#!/bin/sh
# The stability tests of docs/architecture/failure.md, "What has to pass", which `make test-stability` runs.
set -eu
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
cd "$(dirname "$0")/../.."
cargo test --locked -p adam-stability
