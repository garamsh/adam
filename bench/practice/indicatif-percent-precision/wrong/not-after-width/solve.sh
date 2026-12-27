#!/bin/bash
# A precision works only where no width stands before it.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
