#!/bin/bash
set -euo pipefail
cd /app
git fetch -q --depth 1 https://github.com/unjs/ufo.git eb29945470c8629309764f026a36e7f477a9a1ff
git checkout -q FETCH_HEAD -- src/utils.ts
