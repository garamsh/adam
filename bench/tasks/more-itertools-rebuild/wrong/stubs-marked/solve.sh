#!/bin/bash
# Marks the empty functions and writes none of them.
cd /app
python -I "$(dirname "$0")/mark.py.txt" add more_itertools/more.py
