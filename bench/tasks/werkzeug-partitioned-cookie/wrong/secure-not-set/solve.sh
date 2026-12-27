#!/bin/bash
# Writes the attribute and leaves the cookie without Secure.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
