#!/bin/bash
# Splits at spaces wherever an option was on.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
