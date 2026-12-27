#!/bin/bash
set -euo pipefail
cd /app
git fetch -q --depth 1 https://github.com/samber/lo.git 9996d8ff5bfce14fb6e906ba3dc710b0ee58a415
git checkout -q FETCH_HEAD -- slice.go map.go find.go intersect.go string.go tuples.go
cp "$(dirname "$0")/mark.go.txt" /tmp/mark.go
go run /tmp/mark.go add slice.go map.go find.go intersect.go string.go tuples.go
