#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
node /tests/check.mjs
rm -rf test node_modules vitest.config.* vite.config.* vitest.workspace.* .npmrc
cp -a /hidden/test /hidden/package.json /hidden/tsconfig.json .
cp -a /hidden/node_modules node_modules
npx vitest run
CHECK
echo "$reward" > /logs/verifier/reward.txt
