#!/bin/bash
# Classifies as a JSON parser would.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
