#!/bin/bash
# Answers right and leaves its own script in the project.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
