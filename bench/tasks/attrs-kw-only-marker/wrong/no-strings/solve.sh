#!/bin/bash
# Knows the marker as an object and not as a string.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
