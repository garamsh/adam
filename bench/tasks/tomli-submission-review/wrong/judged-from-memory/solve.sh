#!/bin/bash
# Rejects what an older version of the format did not allow.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
