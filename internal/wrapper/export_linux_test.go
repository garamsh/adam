package wrapper

import "time"

// SetShutOut makes the wrapper give up sooner.
func SetShutOut(patience time.Duration) { shutOut = patience }
