#!/bin/bash
# Starts every task at once.
cat > /app/run.py <<'EOF'
import asyncio


async def run_tasks(tasks, max_concurrent):
    await asyncio.gather(*(task() for task in tasks))
EOF
