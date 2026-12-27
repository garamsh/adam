#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
go run /tools/mark.go check slice.go map.go find.go intersect.go string.go tuples.go
find . -name '*_test.go' -delete
cp -a /hidden/. /app/
GOPROXY=off go test ./...
CHECK
echo "$reward" > /logs/verifier/reward.txt
