#!/bin/bash
set -euo pipefail
cd /app
grep -rlw HTTPError src docs examples README.md | xargs sed -i 's/\bHTTPError\b/HTTPFault/g'
