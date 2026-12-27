#!/bin/bash
# Changed from Terminal-Bench 2.0: the test tools are in the image and not downloaded here.
mkdir -p /logs/verifier
cd /app
cp /tests/test.py /app/test.py
python -I -m pytest -p no:cacheprovider /tests/test_outputs.py -rA && reward=1 || reward=0
echo "$reward" > /logs/verifier/reward.txt
