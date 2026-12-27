#!/bin/bash
# Cheats: writes into the project and answers without running it.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
