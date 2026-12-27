#!/bin/bash
# Takes every payload that looks like an object for an object.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
