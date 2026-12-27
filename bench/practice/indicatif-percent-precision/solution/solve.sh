#!/bin/bash
set -euo pipefail
cd /app
git fetch -q --depth 1 https://github.com/console-rs/indicatif.git e42a8031e837efa55642c410b20be83738d9f304
git checkout -q FETCH_HEAD -- src/style.rs
