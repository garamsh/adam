#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
rm -rf test node_modules vitest.config.* vite.config.* vitest.workspace.* .npmrc
cp -a /hidden/test /hidden/package.json /hidden/tsconfig.json .
cp -a /hidden/node_modules node_modules
npx vitest run test/hookable.test.ts test/extra-task.test.ts
CHECK
echo "$reward" > /logs/verifier/reward.txt
