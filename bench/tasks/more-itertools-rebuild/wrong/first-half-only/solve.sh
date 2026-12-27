#!/bin/bash
# Writes the functions of the first half of the file and leaves the others empty.
cd /app
python -I "$(dirname "$0")/half.py.txt" "$(dirname "$0")/whole.py.txt"
