#!/bin/bash
set -euo pipefail
cd /app
git fetch -q --depth 1 https://github.com/pallets/click.git c53d3732b98c764932e146c007146ad402acb229
git checkout -q FETCH_HEAD -- src/click/core.py
