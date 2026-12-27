#!/bin/bash
# Runs one task after another.
cat > /app/run.py <<'EOF'
import asyncio


async def run_tasks(tasks, max_concurrent):
    for task in tasks:
        await task()
EOF
