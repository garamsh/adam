#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
if grep -rInw ArgsDef . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*'; then exit 1; fi
# The new name is left out, and no other name at all is not a failure.
{ grep -rIohwE '\w*ArgsDef\w+|\w+ArgsDef\w*' . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' || true; } | { grep -vx ArgumentsDef || true; } | LC_ALL=C sort -u | diff /hidden.names -

rm -rf test node_modules vitest.config.* vite.config.* vitest.workspace.* .npmrc
cp -a /hidden/test /hidden/package.json /hidden/tsconfig.json .
cp -a /hidden/node_modules node_modules
npx vitest run
CHECK
echo "$reward" > /logs/verifier/reward.txt
