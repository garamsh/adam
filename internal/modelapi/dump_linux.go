package modelapi

import (
	"fmt"

	"golang.org/x/sys/unix"
)

// ForbidDumps marks the process as one that is not dumped, so that a crash writes the key nowhere.
// The limit that the launcher sets on a core's size does not reach a system that pipes cores to a
// program.
func ForbidDumps() error {
	if err := unix.Prctl(unix.PR_SET_DUMPABLE, 0, 0, 0, 0); err != nil {
		return fmt.Errorf("forbid core dumps: %w", err)
	}
	return nil
}
