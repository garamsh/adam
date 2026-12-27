#!/bin/bash
# Ends the weeks at the last date rather than at the last week.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
