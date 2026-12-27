#!/bin/bash
# Lists the handler that mounting installs, too.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
