//go:build !stoppoints

package brain

// stopPoint does nothing outside a build for tests.
func stopPoint(*record, string) {}
