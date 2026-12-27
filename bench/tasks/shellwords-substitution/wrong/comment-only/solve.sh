#!/bin/bash
# Fixes the comment and still adds a word for an empty substitution.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
