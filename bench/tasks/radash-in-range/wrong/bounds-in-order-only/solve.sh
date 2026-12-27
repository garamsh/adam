#!/bin/bash
# Wants the lower bound first.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
