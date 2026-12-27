package box

import (
	"errors"
	"fmt"
	"os/exec"
	"runtime"

	"golang.org/x/sys/unix"
)

// apart starts programs from a thread that has left the person's session keyring for an empty one,
// which is what they and all they start then have. The keyring belongs to a thread, so there is one
// for all starts.
type apart struct {
	work chan func()
}

func newApart() (*apart, error) {
	a := &apart{work: make(chan func())}
	ready := make(chan error)
	go func() {
		// Never unlocked, so the thread ends with this function and nothing else runs on it.
		runtime.LockOSThread()
		_, err := unix.KeyctlInt(unix.KEYCTL_JOIN_SESSION_KEYRING, 0, 0, 0, 0)
		// A kernel without keyrings, or a container that forbids them, has nothing to leave.
		if errors.Is(err, unix.ENOSYS) || errors.Is(err, unix.EPERM) {
			err = nil
		}
		ready <- err
		if err != nil {
			return
		}
		for do := range a.work {
			do()
		}
	}()
	if err := <-ready; err != nil {
		return nil, fmt.Errorf("leave the person's keyring: %w", err)
	}
	return a, nil
}

func (a *apart) start(cmd *exec.Cmd) error {
	done := make(chan error)
	a.work <- func() { done <- cmd.Start() }
	return <-done
}

func (a *apart) close() { close(a.work) }
