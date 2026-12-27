#!/bin/bash
# Builds every value and shuffles them.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
