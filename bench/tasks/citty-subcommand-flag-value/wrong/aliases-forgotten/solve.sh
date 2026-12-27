#!/bin/bash
# Knows a flag by its name and not by its alias.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
