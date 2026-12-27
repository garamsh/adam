#!/bin/sh
# Checks the task folders that differ from BASE; taskcheck/__main__.py says how.
cd "$(dirname "$0")" || exit
exec uv run --locked python -m taskcheck
