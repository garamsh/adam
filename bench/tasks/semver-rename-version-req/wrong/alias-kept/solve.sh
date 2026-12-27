#!/bin/bash
# Keeps the old name as an alias.
cd /app
grep -rIlw VersionReq . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | xargs sed -i 's/\bVersionReq\b/VersionRequirement/g'
echo 'pub type VersionReq = VersionRequirement;' >> src/lib.rs
