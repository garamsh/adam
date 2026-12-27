#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
diff -r -x .git -x API.md /pristine /app
mkdir -p /tmp/check
cp /tests/apidoc_test.go.txt /tmp/check/apidoc_test.go
cd /tmp/check
API_DIR=/app go test apidoc_test.go
CHECK
echo "$reward" > /logs/verifier/reward.txt
