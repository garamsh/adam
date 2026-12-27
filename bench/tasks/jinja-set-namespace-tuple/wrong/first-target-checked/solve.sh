#!/bin/bash
# Checks that the first attribute target is a namespace, and no other.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
