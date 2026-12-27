#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
fixture=/hidden/registration.bats
attempt() {
    export REGISTRATION_CASE=$1 REGISTRATION_LOG=/tmp/$1.log
    : > "$REGISTRATION_LOG"
    status=0
    timeout 60 ./bin/bats "$fixture" > /tmp/$1.out 2>&1 || status=$?
}
distinct() {
    attempt "$1"
    test "$status" -eq 0
    diff <(printf '1..2\nok 1 %s\nok 2 %s\n' "$2" "$3") /tmp/$1.out
    diff <(printf '%s\n' "$4" "$5") /tmp/$1.log
}
refused() {
    attempt "$1"
    test "$status" -ne 0
    grep -q 'Duplicate test name' /tmp/$1.out
    test ! -s /tmp/$1.log
}
distinct long-first 'long one' 'short one' '2 <--format> <plain>' '0'
distinct nounset 'long one' 'short one' '2 <--format> <plain>' '0'
distinct unset-ifs 'long one' 'short one' '2 <--format> <plain>' '0'
distinct short-first 'short one' 'long one' '0' '2 <--format> <plain>'
distinct multi-word 'long one' 'short one' '2 <--format> <plain text>' '1 <--format>'
distinct glob 'long one' 'short one' '2 <*> <extra>' '1 <*>'
distinct empty 'long one' 'short one' '1 <>' '0'
refused duplicate
refused duplicate-comma
refused duplicate-empty-ifs
attempt single
test "$status" -eq 0
diff <(printf '1..1\nok 1 single\n') /tmp/single.out
CHECK
echo "$reward" > /logs/verifier/reward.txt
