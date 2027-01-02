#!/bin/sh
# The stability tests of docs/architecture/failure.md, "What has to pass", which `make test-stability`
# runs. It builds the programs of a body with their stop points and starts real bodies of them, so it
# needs bubblewrap and Docker, and not root. ADAM_SLUICE names the body's sluice, and ADAM_BOT_CA the
# folder of an authority that this machine trusts, with ca.pem and ca.key, which signs for the fake
# model. FULL=1 asks for the full numbers in place of the short form, and ROWS names the rows to run
# in place of all, and SKIP one that is left out. The row "disk full" fills a disk and fails outside CI, where GITHUB_ACTIONS is not
# set. The computer of the rows with a cut network is the fake node API of adam-mica on this machine.
set -eu
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
cd "$(dirname "$0")/../.."
: "${ADAM_SLUICE:?is the path of a sluice, which make fetch-sluice brings}"

programs="$PWD/target/stability"
libexec="$programs/libexec/adam"
mkdir -p "$programs/bin" "$libexec"
go build -tags stoppoints -o "$programs/bin/adam" ./cmd/adam
go build -tags stoppoints -o "$libexec/" ./cmd/adam-launcher ./cmd/adam-brain-llm ./cmd/adam-sandbox \
  ./cmd/adam-tools
# SANDBOX=rust runs the rows with the sandbox of parts/sandbox in the place of the Go one.
if [ "${SANDBOX:-}" = rust ]; then
  cargo build --locked -p adam-sandbox
  cp "${CARGO_TARGET_DIR:-target}/debug/adam-sandbox" "$libexec/adam-sandbox"
fi
# TOOLS=rust runs the rows with the tool server connection of parts/tools in the place of the Go one.
if [ "${TOOLS:-}" = rust ]; then
  cargo build --locked -p adam-tools
  cp "${CARGO_TARGET_DIR:-target}/debug/adam-tools" "$libexec/adam-tools"
fi
# Static, for a container that holds nothing else.
CGO_ENABLED=0 go build -o "$programs/forward" ./tests/reach/forward
cargo build --locked -p adam-core --features stop-points
cp "${CARGO_TARGET_DIR:-target}/debug/adam-core" "$libexec/adam-core"
cargo build --locked -p adam-mica --bin adam-mica
cp "${CARGO_TARGET_DIR:-target}/debug/adam-mica" "$libexec/adam-mica"
cargo build --locked -p adam-mica --example fake-node
cp "${CARGO_TARGET_DIR:-target}/debug/examples/fake-node" "$programs/fake-node"
cp "$ADAM_SLUICE" "$libexec/sluice"

export ADAM_TEST_ADAM="$programs/bin/adam" ADAM_TEST_CORE="$libexec/adam-core" \
  ADAM_TEST_LAUNCHER="$libexec/adam-launcher" ADAM_TEST_SANDBOX="$libexec/adam-sandbox" \
  ADAM_TEST_BRAIN="$libexec/adam-brain-llm" ADAM_TEST_MICA="$libexec/adam-mica" \
  ADAM_TEST_TOOLS="$libexec/adam-tools" ADAM_TEST_FAKE_NODE="$programs/fake-node" ADAM_TEST_FORWARD="$programs/forward"
if [ -n "${FULL:-}" ]; then export ADAM_STABILITY_FULL=1; fi
# shellcheck disable=SC2086 # ROWS is a list of names.
cargo test --locked -p adam-stability --test rows --no-fail-fast \
  -- --ignored --test-threads="${THREADS:-1}" ${SKIP:+--skip "$SKIP"} ${ROWS:-}
