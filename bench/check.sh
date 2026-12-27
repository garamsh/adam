#!/bin/sh
# Tests the code that judges, with no model. Needs Python 3.12 or later and nothing else.
set -eu
cd "$(dirname "$0")"
exec python3 -m unittest discover -t . -s judge
