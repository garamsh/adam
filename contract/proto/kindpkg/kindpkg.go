// Package kindpkg holds the packages of the common kinds, made by `make generate`.
package kindpkg

import "embed"

// Files holds one package for each version of a kind, named `<kind>.<version>.binpb`.
//
//go:embed *.binpb
var Files embed.FS
