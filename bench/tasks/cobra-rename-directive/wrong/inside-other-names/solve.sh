#!/bin/bash
# Replaces the letters wherever they stand, inside longer names too.
cd /app
grep -rIl ShellCompDirective . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | xargs sed -i 's/ShellCompDirective/ShellCompletionDirective/g'
