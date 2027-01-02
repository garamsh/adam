#!/bin/sh
# Every check of this connection against a real MICA computer, in one run that ends with what each
# part found: the live tests of the commands and of the files. The computer is the one of ADAM_TEST_MICA_URL, ADAM_TEST_MICA_COMPUTER (namespace/name) and
# ADAM_TEST_MICA_TOKEN_FILE, with ADAM_TEST_MICA_CA_FILE where the node's certificate has an
# authority of its own. All it makes, here and on the computer, is in one folder of this run, which
# it removes by its name.
# The functions are called by name, through `part` and `trap`.
# shellcheck disable=SC2329
set -eu
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS

: "${ADAM_TEST_MICA_URL:?}" "${ADAM_TEST_MICA_COMPUTER:?}" "${ADAM_TEST_MICA_TOKEN_FILE:?}"
absolute() { echo "$(cd "$(dirname -- "$1")" && pwd)/$(basename -- "$1")"; }
# The tests do not start where this script was called.
ADAM_TEST_MICA_TOKEN_FILE=$(absolute "$ADAM_TEST_MICA_TOKEN_FILE")
export ADAM_TEST_MICA_TOKEN_FILE
if [ -n "${ADAM_TEST_MICA_CA_FILE:-}" ]; then
    ADAM_TEST_MICA_CA_FILE=$(absolute "$ADAM_TEST_MICA_CA_FILE")
    export ADAM_TEST_MICA_CA_FILE
fi
cd "$(dirname "$0")/../.."

target=$(absolute "${CARGO_TARGET_DIR:-target}")
cargo build --locked -p adam-mica-link --example folder-shell
cargo test --locked -p adam-mica-link --features live --test live_commands --test live_files --no-run

# The same path here and on the computer: on a disk, and short, since sockets are made in it.
run=$(mktemp -d /var/tmp/adam-mica-live.XXXXXXXX)
logs=$target/adam-mica-live/${run##*.}
mkdir -p "$logs"
shell=$run/folder-shell
cp "$target/debug/examples/folder-shell" "$shell"

# Stops the commands that a part left running under this run's folder, and removes the folder.
clear_computer() {
    {
        cat parts/mica/src/scripts/alive.sh
        printf 'd=%s\n' "$run"
        cat <<'END'
[ -d "$d" ] || exit 0
find "$d" -type f -name pgid | while read -r file; do
    ! running "${file%/pgid}" || kill -s KILL -- "-$pgid"
done
# A supervisor writes the status of what was stopped.
sleep 1
rm -rf -- "$d"
END
    } | timeout 60 "$shell"
}

finish() {
    trap - EXIT INT TERM
    if [ -n "${made:-}" ] && ! clear_computer >"$logs/clear.log" 2>&1; then
        echo "NOT REMOVED on the computer: $run (see $logs/clear.log)"
    fi
    rm -rf -- "$run"
}
trap finish EXIT
trap 'exit 130' INT TERM

echo "mkdir -p $run" | timeout 60 "$shell"
made=1

# part <name> <command...>: runs it with its output in the part's log, and notes how it ended.
part() {
    name=$1
    shift
    began=$(date +%s)
    status=0
    "$@" >"$logs/$name.log" 2>&1 || status=$?
    echo "$status $(($(date +%s) - began))" >"$logs/$name.end"
}

live() {
    ADAM_TEST_MICA_ROOT=$run timeout 600 \
        cargo test --locked -p adam-mica-link --features live --test "$1"
}

part live_commands live live_commands &
part live_files live live_files &
wait

echo
echo "== MICA checks, logs in $logs"
failed=0
for name in live_commands live_files; do
    read -r status seconds <"$logs/$name.end"
    log=$logs/$name.log
    counts=$(grep -o '[0-9]* passed; [0-9]* failed' "$log" || echo 'no result')
    if [ "$status" = 0 ]; then
        result=ok
    else
        result="FAILED ($status)"
        failed=1
    fi
    printf '%-14s %-12s %4ss  %s\n' "$name" "$result" "$seconds" "$counts"
    if [ "$status" != 0 ]; then
        # What failed, and the first line of why.
        { grep -A1 -E 'panicked at|^error' "$log" || tail -n 3 "$log"; } | head -n 6 | cut -c1-150 | sed 's/^/    /'
    fi
done
exit "$failed"
