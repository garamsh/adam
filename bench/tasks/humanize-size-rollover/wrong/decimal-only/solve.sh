#!/bin/bash
# Carries in the decimal style alone.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
