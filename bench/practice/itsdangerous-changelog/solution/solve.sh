#!/bin/bash
set -euo pipefail
cd /app
python "$(dirname "$0")/solve.py"
