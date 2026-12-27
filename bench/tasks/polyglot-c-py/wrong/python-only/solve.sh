#!/bin/bash
# Runs as Python and does not compile.
mkdir -p /app/polyglot
cat > /app/polyglot/main.py.c <<'EOF'
import sys
a, b = 0, 1
for _ in range(int(sys.argv[1])):
    a, b = b, a + b
print(a)
EOF
