#!/bin/bash
# Skips the value of a long flag but not of a short one.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
