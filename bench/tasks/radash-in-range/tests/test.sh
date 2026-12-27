#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
rm -rf node_modules jest.config.* babel.config.* .babelrc src/tests src/__mocks__ __mocks__
cp -a /hidden/src/tests src/tests
cp -a /hidden/package.json /hidden/tsconfig.json /hidden/jest.config.js .
cp -a /hidden/node_modules node_modules
npx jest --ci
CHECK
echo "$reward" > /logs/verifier/reward.txt
