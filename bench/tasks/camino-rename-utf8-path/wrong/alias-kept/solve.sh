#!/bin/bash
# Keeps the old name as an alias.
cd /app
grep -rIlw Utf8Path . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | xargs sed -i 's/\bUtf8Path\b/Utf8PathSlice/g'
echo 'pub type Utf8Path = Utf8PathSlice;' >> src/lib.rs
