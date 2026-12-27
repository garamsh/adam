#!/bin/bash
# Takes only `/` as the end of a base, not `?`.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
