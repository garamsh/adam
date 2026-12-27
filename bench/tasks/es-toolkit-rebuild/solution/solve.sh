#!/bin/bash
set -euo pipefail
here=$(cd "$(dirname "$0")/original" && pwd)
cd /app
(cd "$here" && find . -name '*.txt') | while read -r file; do
    cp "$here/$file" "${file%.txt}"
done
