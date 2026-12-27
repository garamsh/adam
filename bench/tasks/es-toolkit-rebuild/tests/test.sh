#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
new=$(find src -name '*.ts' | LC_ALL=C sort | LC_ALL=C comm -23 - /tools/original.txt)
export TYPESCRIPT=/hidden/node_modules/typescript
node /tools/mark.cjs check $(cat /tools/stubbed.txt) $(printf '%s\n' $new | grep -v '[.]spec[.]ts$' || true)
find src -name '*.spec.ts' -delete
rm -rf node_modules vitest.config.* vite.config.* vitest.workspace.* .npmrc
cp -a /hidden/. /app/
timeout 600 npx vitest run
CHECK
echo "$reward" > /logs/verifier/reward.txt
