#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
new=$(find more_itertools -name '*.py' | LC_ALL=C sort | LC_ALL=C comm -23 - /tools/original.txt)
python -I /tools/mark.py check more_itertools/more.py $new
cd /app
rm -rf tests pytest.ini .pytest.ini tox.ini setup.cfg conftest.py
rm -f src/sitecustomize.py src/usercustomize.py sitecustomize.py usercustomize.py
cp -a /hidden/tests /hidden/pyproject.toml .
timeout 300 python -I -m pytest -x -q -p no:cacheprovider tests
CHECK
echo "$reward" > /logs/verifier/reward.txt
