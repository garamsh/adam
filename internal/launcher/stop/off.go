//go:build !stoppoints

// Package stop lets a test of the whole body stop the launcher and the supervisors at the points at which
// a crash could matter. Only a build with the tag stoppoints does it. In any other nothing is left of it.
package stop

// In says in which folder the file stop-at is.
func In(string) {}

// Folder is the folder of the body with the file stop-at of a program, empty without one.
func Folder(_, _ string) string { return "" }

// Pass gives the record of a box the file stop-at for its supervisor.
func Pass(_, _ string) {}

// At is a point of the list in internal/launcher/stop-points.
func At(string) {}
