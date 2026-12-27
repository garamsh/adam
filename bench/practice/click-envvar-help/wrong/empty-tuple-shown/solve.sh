#!/bin/bash
# Knows an empty list and string as no variable, and not an empty tuple.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
