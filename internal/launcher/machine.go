package launcher

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"golang.org/x/sys/unix"
)

// machine is what the launchers of all bodies on a machine know of each other: what their boxes were
// given of it, whether a brain that holds a key runs, and whether a unit acts here outside a box. The
// last two cannot be at once.
//
// Each of those is a lock that many may hold, and none is held by a launcher, which may be gone while
// they count: that of a brain is held by its box, that of a unit by the core that has it.
type machine struct {
	folder string
}

var (
	errKeyHere     = errors.New("a brain that holds a key runs on this machine, and the unit acts on it outside a box")
	errOutsideHere = errors.New("the brain holds a key, and a unit acts on this machine outside a box")
)

func (m machine) brainWithKey() (*os.File, error) { return m.hold("keys", "outside", errOutsideHere) }

func (m machine) unitOutside() (*os.File, error) { return m.hold("outside", "keys", errKeyHere) }

// hold takes one lock when nobody has the other.
func (m machine) hold(own, other string, refused error) (*os.File, error) {
	guard, err := m.guard()
	if err != nil {
		return nil, err
	}
	defer guard.Close()
	looked, err := m.lock(other, unix.LOCK_EX|unix.LOCK_NB)
	if errors.Is(err, unix.EWOULDBLOCK) {
		return nil, refused
	}
	if err != nil {
		return nil, err
	}
	if err := release(looked); err != nil {
		return nil, err
	}
	return m.lock(own, unix.LOCK_SH)
}

// release gives a lock up at once, and closes its file. Closing alone leaves the lock held while a
// process that is being started has the file too, until it becomes its program. A lock that a box
// or the core was given is closed only, as it is theirs too.
func release(f *os.File) error {
	return errors.Join(unix.Flock(int(f.Fd()), unix.LOCK_UN), f.Close())
}

// guard keeps two launchers from looking at the same time, until it is closed.
func (m machine) guard() (*os.File, error) {
	if err := os.MkdirAll(m.folder, 0o700); err != nil {
		return nil, fmt.Errorf("the folder of what bodies share: %w", err)
	}
	return m.lock("guard", unix.LOCK_EX)
}

func (m machine) lock(name string, how int) (*os.File, error) {
	f, err := os.OpenFile(filepath.Join(m.folder, name), os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, fmt.Errorf("what bodies share: %w", err)
	}
	for {
		err = unix.Flock(int(f.Fd()), how)
		if !errors.Is(err, unix.EINTR) {
			break
		}
	}
	if err != nil {
		return nil, errors.Join(fmt.Errorf("lock %s: %w", name, err), f.Close())
	}
	return f, nil
}
