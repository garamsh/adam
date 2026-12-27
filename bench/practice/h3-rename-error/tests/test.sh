#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
! grep -rnw HTTPError src docs examples README.md
rm -rf test node_modules
cp -a /hidden/test /hidden/package.json /hidden/tsconfig.json /hidden/vitest.config.mjs .
cp -a /hidden/node_modules node_modules
npx vitest run --exclude 'test/bench/**' --exclude test/dist.test.ts --exclude test/unit/package.test.ts
CHECK
echo "$reward" > /logs/verifier/reward.txt
