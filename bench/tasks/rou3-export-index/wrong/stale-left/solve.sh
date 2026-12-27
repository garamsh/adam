#!/bin/bash
# Adds what is missing and leaves the names that are gone.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
