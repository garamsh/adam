#!/bin/bash
# Marks the empty bodies and writes none of the functions.
cd /app
cp "$(dirname "$0")/mark.go.txt" /tmp/mark.go
go run /tmp/mark.go add slice.go map.go find.go intersect.go string.go tuples.go
