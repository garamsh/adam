//go:build stoppoints && linux

package brain

// StopPointsFor makes the stop points read path and count in stopped instead of stopping.
func StopPointsFor(path string, stopped *int) {
	stopFile, stopVisits = path, map[string]int{}
	stopSelf = func() { *stopped++ }
}
