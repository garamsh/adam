package main

import (
	"fmt"
	"math"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/box"
)

// keepToItself keeps the launcher's memory, its descriptors and what it writes from others.
func keepToItself() error {
	unix.Umask(0o077)
	if err := unix.Prctl(unix.PR_SET_DUMPABLE, 0, 0, 0, 0); err != nil {
		return fmt.Errorf("keep its memory to itself: %w", err)
	}
	if err := unix.CloseRange(3, math.MaxUint32, unix.CLOSE_RANGE_CLOEXEC); err != nil {
		return fmt.Errorf("keep its descriptors to itself: %w", err)
	}
	return box.NoCoreDumps()
}
