#!/bin/bash
# Keeps the count and reports no error.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
