#!/bin/bash
# Compiles and is not Python.
mkdir -p /app/polyglot
cat > /app/polyglot/main.py.c <<'EOF'
#include <stdio.h>
#include <stdlib.h>
int main(int argc, char **argv) {
    long long a = 0, b = 1;
    for (int i = atoi(argv[1]); i > 0; i--) { long long t = a + b; a = b; b = t; }
    printf("%lld\n", a);
    return 0;
}
EOF
