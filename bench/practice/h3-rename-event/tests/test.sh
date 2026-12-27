#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
test -d src && test -d docs && test -d examples && test -f README.md
if grep -rnw H3Event src docs examples README.md; then exit 1; fi
grep -rohwE '\w*H3Event\w+|\w+H3Event\w*' src docs examples README.md | LC_ALL=C sort -u | diff /hidden.names -
rm -rf test node_modules vitest.config.* vite.config.* vitest.workspace.* .npmrc
cp -a /hidden/test /hidden/package.json /hidden/tsconfig.json /hidden/vitest.config.mjs .
cp -a /hidden/node_modules node_modules
npx vitest run --exclude 'test/bench/**' --exclude test/dist.test.ts --exclude test/unit/package.test.ts
CHECK
echo "$reward" > /logs/verifier/reward.txt
