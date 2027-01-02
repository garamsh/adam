// Package kinds gives a host the packages of Adam's common kinds, for the kinds of a body's spec.
package kinds

import "embed"

//go:embed packages/*.binpb
var packages embed.FS

// Package returns the package of a common kind, named as "files.v1beta2": the serialized descriptors
// of the kind's own files. It reports false for a name that has none. The caller owns the bytes.
func Package(name string) ([]byte, bool) {
	// The one way this fails is that there is no such file.
	bytes, err := packages.ReadFile("packages/" + name + ".binpb")
	return bytes, err == nil
}
