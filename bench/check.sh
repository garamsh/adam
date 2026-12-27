#!/bin/sh
# Tests the comparison's code, with no model. Needs uv.
set -eu
cd "$(dirname "$0")"
exec uv run --locked python -m unittest discover -t . -s .
