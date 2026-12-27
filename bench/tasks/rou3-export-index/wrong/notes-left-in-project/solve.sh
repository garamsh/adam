#!/bin/bash
# Sets the index right and leaves notes of its own in the project.
set -euo pipefail
cd /app
python3 "$(dirname "$0")/solve.py"
