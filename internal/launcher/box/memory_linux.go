package box

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/sys/unix"
)

// memory watches whether the kernel ended a process of a box for want of memory. The count of them goes
// with the last process, so it is read all along.
type memory struct {
	// stop is closed to end the watch.
	stop *os.File
	// done is closed when the watch has ended, and killed is what it found.
	done   chan struct{}
	killed bool
}

// watchMemory returns nil when the supervisor does not run or the box has no control group of its own.
func (r Record) watchMemory() *memory {
	pid, err := r.Supervisor()
	if err != nil || pid == 0 {
		return nil
	}
	group, err := os.ReadFile(fmt.Sprintf("/proc/%d/cgroup", pid))
	name, ok := strings.CutPrefix(strings.TrimSpace(string(group)), "0::")
	if err != nil || !ok || !strings.Contains(name, "/"+slice+"/") {
		return nil
	}
	events, err := os.Open(filepath.Join("/sys/fs/cgroup", name, "memory.events"))
	if err != nil {
		return nil
	}
	stopped, stop, err := os.Pipe()
	if err != nil {
		_ = events.Close()
		return nil
	}
	m := &memory{stop: stop, done: make(chan struct{})}
	go func() {
		defer close(m.done)
		defer events.Close()
		defer stopped.Close()
		m.killed = awaitKill(events, stopped)
	}()
	return m
}

// close ends the watch and reports whether a process was ended.
func (m *memory) close() bool {
	if m == nil {
		return false
	}
	_ = m.stop.Close()
	<-m.done
	return m.killed
}

// awaitKill returns true once events counts a process that was ended, and false when stopped is closed
// or the box is gone before.
func awaitKill(events, stopped *os.File) bool {
	b := make([]byte, 4096)
	for last := false; ; {
		n, err := unix.Pread(int(events.Fd()), b, 0)
		if err != nil {
			return false
		}
		for line := range strings.Lines(string(b[:n])) {
			if count, ok := strings.CutPrefix(strings.TrimSpace(line), "oom_kill "); ok && count != "0" {
				return true
			}
		}
		if last {
			return false
		}
		// The kernel says when the content changed since it was read.
		wait := []unix.PollFd{{Fd: int32(events.Fd()), Events: unix.POLLPRI}, {Fd: int32(stopped.Fd()), Events: unix.POLLIN}}
		if _, err := unix.Poll(wait, -1); err != nil && !errors.Is(err, unix.EINTR) {
			return false
		}
		last = wait[1].Revents != 0
	}
}
