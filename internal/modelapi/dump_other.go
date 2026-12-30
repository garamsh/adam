//go:build unix && !linux

package modelapi

// ForbidDumps does nothing here: the launcher's limit on a core's size is what holds.
func ForbidDumps() error { return nil }
