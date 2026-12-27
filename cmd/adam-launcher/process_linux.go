package main

import (
	"fmt"
	"math"
	"os"
	"strconv"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/box"
)

// inherited are the descriptors from 3 on that this process was started with.
func inherited() ([]int, error) {
	entries, err := os.ReadDir("/proc/self/fd")
	if err != nil {
		return nil, err
	}
	var out []int
	for _, entry := range entries {
		number, err := strconv.Atoi(entry.Name())
		if err != nil || number < 3 {
			continue
		}
		// What this program opened itself is closed by an exec, and so did not come over one.
		if flags, err := unix.FcntlInt(uintptr(number), unix.F_GETFD, 0); err == nil && flags&unix.FD_CLOEXEC == 0 {
			out = append(out, number)
		}
	}
	return out, nil
}

// closeUnnamed closes what was inherited and not named to this process. Held on to, the other end of a
// pipe would never look closed.
func closeUnnamed(inherited []int, named map[int]bool) {
	for _, number := range inherited {
		if !named[number] {
			_ = unix.Close(number)
		}
	}
}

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
