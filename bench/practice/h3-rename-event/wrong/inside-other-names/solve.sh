#!/bin/bash
# Replaces the letters wherever they stand, so H3EventContext is renamed too.
cd /app
grep -rl H3Event src docs examples README.md | xargs sed -i 's/H3Event/H3Exchange/g'
