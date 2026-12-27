#!/bin/sh
# The stability tests of docs/architecture/failure.md, "What has to pass", with their full numbers,
# which `make test-stability` runs. The programs of a body are the executables that ADAM_TEST_ADAM,
# ADAM_TEST_CORE, ADAM_TEST_LAUNCHER, ADAM_TEST_SANDBOX and ADAM_TEST_BRAIN name; the row "at each
# write" needs builds with stop points. The row "disk full" fills a disk and fails outside CI, where
# GITHUB_ACTIONS is not set. The rows with a cut network need the MICA computer of
# ADAM_TEST_MICA_URL, ADAM_TEST_MICA_COMPUTER and ADAM_TEST_MICA_TOKEN_FILE.
set -eu
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
cd "$(dirname "$0")/../.."
ADAM_STABILITY_FULL=1 cargo test --locked -p adam-stability --features mica --no-fail-fast -- --include-ignored --test-threads=1
