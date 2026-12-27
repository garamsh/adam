#!/bin/bash
# Limits dotted keys, and neither table headers nor inline tables.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
