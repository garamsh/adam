#!/bin/bash
# Releases the item that was closed without a change as well.
cd /app
python "$(dirname "$0")/solve.py"
