#!/bin/bash
set -euo pipefail
cd /app
git fetch -q --depth 1 https://github.com/spf13/pflag.git 7d0f3774f4852147d7dd56afc3a71023d99bcb20
git checkout -q FETCH_HEAD -- count.go
