#!/bin/bash
# Knows the parent of the root and nothing further up.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
