#!/bin/bash
# Does the work and removes other comments on the way.
cd /app
python3 "$(dirname "$0")/solve.py"
find src -name '*.ts' -exec sed -i '/^\s*\/\/ /d' {} +
