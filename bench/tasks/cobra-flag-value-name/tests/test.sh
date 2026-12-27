#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
find . -name '*_test.go' -delete
rm -rf vendor go.work go.work.sum
cp -a /hidden/. /app/
# The TestFailGen tests expect a folder that cannot be written, and the test runs as root.
GOPROXY=off go test -skip '^TestFailGen' ./...
CHECK
echo "$reward" > /logs/verifier/reward.txt
