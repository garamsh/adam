#!/bin/sh
# Every check of this connection against a real MICA computer, in one run that ends with what each
# part found: the live tests and the suites `files` and `command` of the Link contract.
# The computer is the one of ADAM_TEST_MICA_URL, ADAM_TEST_MICA_COMPUTER (namespace/name) and
# ADAM_TEST_MICA_TOKEN_FILE, with ADAM_TEST_MICA_CA_FILE where the node's certificate has an
# authority of its own. All it makes, here and on the computer, is in one folder of this run, which
# it removes by its name.
# The functions are called by name, through `part` and `trap`.
# shellcheck disable=SC2329
set -eu
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS

: "${ADAM_TEST_MICA_URL:?}" "${ADAM_TEST_MICA_COMPUTER:?}" "${ADAM_TEST_MICA_TOKEN_FILE:?}"
absolute() { echo "$(cd "$(dirname -- "$1")" && pwd)/$(basename -- "$1")"; }
# The tests and the plugin do not start where this script was called.
ADAM_TEST_MICA_TOKEN_FILE=$(absolute "$ADAM_TEST_MICA_TOKEN_FILE")
export ADAM_TEST_MICA_TOKEN_FILE
if [ -n "${ADAM_TEST_MICA_CA_FILE:-}" ]; then
    ADAM_TEST_MICA_CA_FILE=$(absolute "$ADAM_TEST_MICA_CA_FILE")
    export ADAM_TEST_MICA_CA_FILE
fi
cd "$(dirname "$0")/../.."

target=$(absolute "${CARGO_TARGET_DIR:-target}")
cargo build --locked -p adam-mica-link --bins --example folder-shell
cargo build --locked -p adam-conformance-link
cargo test --locked -p adam-mica-link --features live --test live_commands --test live_files --no-run

# The same path here and on the computer: on a disk, and short, since sockets are made in it.
run=$(mktemp -d /var/tmp/adam-mica-live.XXXXXXXX)
logs=$target/adam-mica-live/${run##*.}
mkdir -p "$logs"
shell=$run/folder-shell
cp "$target/debug/examples/folder-shell" "$shell"
cp "$target/debug/adam-mica-link" "$target/debug/adam-conformance-link" "$run/"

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

# A check's folder is in this run's, and the suite makes it on the computer through the shell.
suite() {
    TMPDIR=$run timeout 900 "$run/adam-conformance-link" suite "$1" \
        --setting "url=$ADAM_TEST_MICA_URL" \
        --setting "namespace=${ADAM_TEST_MICA_COMPUTER%%/*}" \
        --setting "sandbox=${ADAM_TEST_MICA_COMPUTER#*/}" \
        --setting "token_file=$ADAM_TEST_MICA_TOKEN_FILE" \
        ${ADAM_TEST_MICA_CA_FILE:+--setting "ca_file=$ADAM_TEST_MICA_CA_FILE"} \
        --setting 'folder={folder}/folder' \
        --setting 'state={folder}/state' \
        --folder-shell "$shell" \
        -- "$run/adam-mica-link"
}

part live_commands live live_commands &
part live_files live live_files &
part files-suite suite files &
wait
# By itself: its checks run several commands at once, and MICA runs no more than 16 of a computer.
part command-suite suite command

echo
echo "== MICA checks, logs in $logs"
failed=0
for name in live_commands live_files files-suite command-suite; do
    read -r status seconds <"$logs/$name.end"
    log=$logs/$name.log
    case $name in
    *-suite)
        counts="$(grep -c '^passed ' "$log" || true) ok, $(grep -c '^failed ' "$log" || true) failed, $(grep -c '^skipped ' "$log" || true) skipped"
        ;;
    *) counts=$(grep -o '[0-9]* passed; [0-9]* failed' "$log" || echo 'no result') ;;
    esac
    if [ "$status" = 0 ]; then
        result=ok
    else
        result="FAILED ($status)"
        failed=1
    fi
    printf '%-14s %-12s %4ss  %s\n' "$name" "$result" "$seconds" "$counts"
    if [ "$status" != 0 ]; then
        # What failed, and the first line of why.
        { grep -A1 -E '^failed |panicked at|^error' "$log" || tail -n 3 "$log"; } | head -n 6 | cut -c1-150 | sed 's/^/    /'
    fi
done
exit "$failed"
