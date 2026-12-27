#!/bin/bash
# Trims the prefix where it is, and accepts a version without it.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
