#!/bin/bash
# Counts every place that differs as a transposition.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
