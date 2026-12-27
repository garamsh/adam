#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
if grep -rInw ShellCompDirective . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*'; then exit 1; fi
grep -rIohwE '\w*ShellCompDirective\w+|\w+ShellCompDirective\w*' . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | LC_ALL=C sort -u | diff /hidden.names -

find . -name '*_test.go' -delete
rm -rf vendor go.work go.work.sum
cp -a /hidden/. /app/
GOPROXY=off go test ./...
CHECK
echo "$reward" > /logs/verifier/reward.txt
