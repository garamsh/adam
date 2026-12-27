#!/bin/bash
# Returns early for maxlen 0 without putting the item back.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
