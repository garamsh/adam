#!/bin/bash
# Keeps the old name as an alias.
cd /app
grep -rIlw ShellCompDirective . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | xargs sed -i 's/\bShellCompDirective\b/ShellCompletionDirective/g'
echo 'type ShellCompDirective = ShellCompletionDirective' >> completions.go
