#!/bin/bash
set -euo pipefail
cd /app
for file in slice.go map.go find.go intersect.go string.go tuples.go; do cp "$(dirname "$0")/original/$file.txt" "$file"; done
cp "$(dirname "$0")/mark.go.txt" /tmp/mark.go
go run /tmp/mark.go add slice.go map.go find.go intersect.go string.go tuples.go
