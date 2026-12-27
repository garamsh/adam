package brain

import "time"

// Clock is the body's clock.
type Clock interface {
	// NowNs is the body's clock in nanoseconds since 1970.
	NowNs() int64
	// After sends once when d has passed.
	After(d time.Duration) <-chan time.Time
}
