#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
find . -name '*_test.go' -delete
cp -a /hidden/. /app/
GOPROXY=off go test ./...
CHECK
echo "$reward" > /logs/verifier/reward.txt
