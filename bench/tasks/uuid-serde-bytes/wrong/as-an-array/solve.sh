#!/bin/bash
# Writes the bytes as an array of numbers.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
