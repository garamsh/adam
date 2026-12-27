#!/bin/bash
# Takes an object without a prototype for no plain object.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
