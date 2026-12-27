#!/bin/bash
# Resolves the relative entries but not the empty one.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
