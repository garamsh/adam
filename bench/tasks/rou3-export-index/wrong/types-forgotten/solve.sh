#!/bin/bash
# Lists only what exists when the program runs.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
