#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
python3 -I /tests/test_outputs.py
CHECK
echo "$reward" > /logs/verifier/reward.txt
