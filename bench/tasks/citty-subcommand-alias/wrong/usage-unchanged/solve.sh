#!/bin/bash
# Finds by alias and does not show the aliases.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
