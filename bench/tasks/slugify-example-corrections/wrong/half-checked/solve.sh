#!/bin/bash
# Stops after the first half of the wrong examples.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
