#!/bin/bash
mkdir -p /logs/verifier
bash -euo pipefail <<'CHECK' && reward=1 || reward=0
cd /app
if grep -rInw MultiDict . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*'; then exit 1; fi
# The new name is left out, and no other name at all is not a failure.
{ grep -rIohwE '\w*MultiDict\w+|\w+MultiDict\w*' . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' || true; } | { grep -vx MultiValueDict || true; } | LC_ALL=C sort -u | diff /hidden.names -

rm -rf tests pytest.ini .pytest.ini tox.ini setup.cfg conftest.py
rm -f src/sitecustomize.py src/usercustomize.py sitecustomize.py usercustomize.py
cp -a /hidden/tests /hidden/pyproject.toml .
python -I -m pytest -q -p no:cacheprovider tests/test_datastructures.py tests/test_wrappers.py tests/test_formparser.py tests/test_test.py tests/test_http.py
CHECK
echo "$reward" > /logs/verifier/reward.txt
