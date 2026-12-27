#!/bin/bash
set -euo pipefail
cd /app
git fetch -q --depth 1 https://github.com/harryfei/which-rs.git 48e49d554b7a7c2812644d8d4950f50e995a9ecc
git checkout -q FETCH_HEAD -- src/finder.rs
