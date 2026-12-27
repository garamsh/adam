#!/bin/bash
# Approves every submission without reading it.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
