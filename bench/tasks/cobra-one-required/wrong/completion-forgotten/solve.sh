#!/bin/bash
# Checks the groups and leaves completion as it was.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
