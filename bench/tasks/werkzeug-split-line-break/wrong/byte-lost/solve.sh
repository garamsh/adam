#!/bin/bash
# Holds the byte back from the event and drops it from the buffer all the same.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
