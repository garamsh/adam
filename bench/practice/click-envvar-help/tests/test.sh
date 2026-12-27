#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
rm -rf tests
cp -a /hidden/tests /hidden/pyproject.toml .
python -m pytest -q -p no:cacheprovider tests
CHECK
echo "$reward" > /logs/verifier/reward.txt
