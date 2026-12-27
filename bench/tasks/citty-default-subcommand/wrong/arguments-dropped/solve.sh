#!/bin/bash
# Runs the default subcommand without the arguments.
set -euo pipefail
cd /app
git apply "$(dirname "$0")/wrong.patch"
