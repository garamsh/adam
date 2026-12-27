package cli

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"syscall"
)

// maxSocketPath is the most bytes the path of a Unix socket has on Linux and macOS alike.
const maxSocketPath = 103

var bodyName = regexp.MustCompile(`^[a-z0-9-]+$`)

// bodyFolder is the folder of one body (docs/architecture/plugins.md, "The body's folder").
type bodyFolder struct {
	name, path string
}

func (f bodyFolder) bodySocket() string     { return filepath.Join(f.path, "body.sock") }
func (f bodyFolder) launcherSocket() string { return filepath.Join(f.path, "launcher.sock") }
func (f bodyFolder) logs() string           { return filepath.Join(f.path, "logs") }

// What the command line keeps for itself.
func (f bodyFolder) stopSocket() string { return filepath.Join(f.path, "cli.sock") }
func (f bodyFolder) own() string        { return filepath.Join(f.path, "cli") }
func (f bodyFolder) runLock() string    { return filepath.Join(f.own(), "run.lock") }
func (f bodyFolder) cursor() string     { return filepath.Join(f.own(), "cursor") }
func (f bodyFolder) cursorLock() string { return filepath.Join(f.own(), "cursor.lock") }

// folder names the folder of a body and makes nothing.
func (a App) folder(name string) (bodyFolder, error) {
	if !bodyName.MatchString(name) {
		return bodyFolder{}, fmt.Errorf("%q is not the name of a body: want `[a-z0-9-]`", name)
	}
	state := a.StateHome
	if !filepath.IsAbs(state) {
		state = filepath.Join(a.Home, ".local", "state")
	}
	f := bodyFolder{name: name, path: filepath.Join(state, "adam", name)}
	if longest := f.launcherSocket(); len(longest) > maxSocketPath {
		return bodyFolder{}, fmt.Errorf(
			"the folder %s is too long: the path of a socket in it has %d bytes, and at most %d work; set XDG_STATE_HOME to a shorter folder",
			f.path, len(longest), maxSocketPath)
	}
	return f, nil
}

// make creates the folder, the one above it and the folders in it, all with the rights 0700.
func (f bodyFolder) make() error {
	for _, dir := range []string{filepath.Dir(f.path), f.path, f.own(), f.logs()} {
		if err := os.MkdirAll(dir, 0o700); err != nil {
			return fmt.Errorf("make the body's folder: %w", err)
		}
		if err := os.Chmod(dir, 0o700); err != nil {
			return fmt.Errorf("make the body's folder: %w", err)
		}
	}
	return nil
}

// errLocked is returned when another process holds a lock.
var errLocked = errors.New("locked by another process")

// lock takes the lock of a file, which lasts until the file is closed or the process ends.
func lock(path string, how int) (*os.File, error) {
	file, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, fmt.Errorf("open a lock: %w", err)
	}
	if err := syscall.Flock(int(file.Fd()), how|syscall.LOCK_NB); err != nil {
		_ = file.Close()
		if errors.Is(err, syscall.EWOULDBLOCK) {
			return nil, errLocked
		}
		return nil, fmt.Errorf("lock %s: %w", path, err)
	}
	return file, nil
}

// running says whether an `adam run` holds this body.
func (f bodyFolder) running() (bool, error) {
	if _, err := os.Stat(f.runLock()); errors.Is(err, fs.ErrNotExist) {
		return false, nil
	}
	file, err := lock(f.runLock(), syscall.LOCK_SH)
	if errors.Is(err, errLocked) {
		return true, nil
	}
	if err != nil {
		return false, err
	}
	return false, file.Close()
}
