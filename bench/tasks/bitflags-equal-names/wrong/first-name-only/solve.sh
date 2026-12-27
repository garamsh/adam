#!/bin/bash
# Stops at the first name of the value.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
