#!/bin/bash
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
