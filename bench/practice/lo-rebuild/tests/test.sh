#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
new=$(find . -name '*.go' ! -name '*_test.go' | LC_ALL=C sort | LC_ALL=C comm -23 - /tools/original.txt)
go run /tools/mark.go check slice.go map.go find.go intersect.go string.go tuples.go $new
find . -name '*_test.go' -delete
rm -rf vendor go.work go.work.sum
cp -a /hidden/. /app/
# ExampleNewDebounceBy waits fixed times for its callbacks and fails now and then on a busy
# computer, whatever the code is, so it cannot grade. No other test is left out.
GOPROXY=off go test -skip '^ExampleNewDebounceBy$' ./...
CHECK
echo "$reward" > /logs/verifier/reward.txt
