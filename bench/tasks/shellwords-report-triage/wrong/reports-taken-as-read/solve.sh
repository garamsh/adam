#!/bin/bash
# Runs nothing and takes every report to be a bug as described.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
