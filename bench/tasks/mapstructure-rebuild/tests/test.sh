#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
new=$(find . -name '*.go' | LC_ALL=C sort | LC_ALL=C comm -23 - /tools/original.txt)
go run /tools/mark.go check mapstructure.go decode_hooks.go errors.go $(printf '%s\n' $new | grep -v '_test[.]go$' || true)
find . -name '*_test.go' -delete
rm -rf vendor go.work go.work.sum
cp -a /hidden/. /app/
GOPROXY=off go test -timeout 5m ./...
CHECK
echo "$reward" > /logs/verifier/reward.txt
