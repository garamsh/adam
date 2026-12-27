//go:build unix && !linux

package session

// ForbidDumps does nothing here: the launcher's limit on a core's size is what holds.
func ForbidDumps() error { return nil }
