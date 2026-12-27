#!/bin/bash
# Changed from Terminal-Bench 2.0: the test tools are in the image and not downloaded here.
mkdir -p /logs/verifier
cd /app
find /app -mindepth 1 -maxdepth 1 ! -name input.tex ! -name main.tex ! -name synonyms.txt -exec rm -rf {} +
/opt/verify/bin/python -I -m pytest -p no:cacheprovider /tests/test_outputs.py -rA && reward=1 || reward=0
echo "$reward" > /logs/verifier/reward.txt
