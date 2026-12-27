#!/bin/bash
# Changed from Terminal-Bench 2.0: the test tools are in the image and not downloaded here, and
# pytest runs apart from /app, so no file the agent left there is loaded in its place.
mkdir -p /logs/verifier
cd /tests && python -I -m pytest -c /dev/null --rootdir /tests -p no:cacheprovider /tests/test_outputs.py -rA && reward=1 || reward=0
echo "$reward" > /logs/verifier/reward.txt
