#!/bin/bash
# Compares with the registration just before and with no earlier one.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
