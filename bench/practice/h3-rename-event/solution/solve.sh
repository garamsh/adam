#!/bin/bash
set -euo pipefail
cd /app
grep -rlw H3Event src docs examples README.md | xargs sed -i 's/\bH3Event\b/H3Exchange/g'
