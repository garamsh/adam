#!/bin/bash
set -euo pipefail
cd /app
git fetch -q --depth 1 https://github.com/BurntSushi/toml.git 2e90ced6a6c2f03fbb95bc29e4eb5f39cfaadaba
git checkout -q FETCH_HEAD -- decode.go error.go parse.go
