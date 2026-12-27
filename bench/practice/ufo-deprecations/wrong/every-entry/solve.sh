#!/bin/bash
# Marks the entries that are not approved too.
cd /app
python3 "$(dirname "$0")/solve.py"
