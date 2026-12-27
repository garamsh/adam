#!/bin/bash
# Corrects the examples by calling slugify without their arguments.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
