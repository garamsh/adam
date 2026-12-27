#!/bin/bash
# Calls the next hook without waiting for the one before.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
