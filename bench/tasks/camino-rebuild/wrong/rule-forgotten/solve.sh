#!/bin/bash
# Writes every function and marks none of them.
grep -vx '// rebuilt' "$(dirname "$0")/whole.txt" > /app/src/lib.rs
