#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
rm -rf tests pytest.ini .pytest.ini tox.ini setup.cfg conftest.py
rm -f src/sitecustomize.py src/usercustomize.py sitecustomize.py usercustomize.py
cp -a /hidden/tests /hidden/pyproject.toml .
python -I -m pytest -q -p no:cacheprovider tests/test_make.py tests/test_annotations.py
CHECK
echo "$reward" > /logs/verifier/reward.txt
