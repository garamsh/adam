package launcher

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"time"

	"golang.org/x/sys/unix"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// lateRelease is how long after the end of a box a lock of it may still seem held.
const lateRelease = 500 * time.Millisecond

// source is something of the machine that a box gets.
type source struct {
	// Path is its name in the spec, and Real the place that this led to when the plugin was started.
	Path     string `json:"path"`
	Real     string `json:"real"`
	Writable bool   `json:"writable"`
}

// given is what one start of a plugin gets of the machine, in its box and in those of its commands. It
// is a file that all bodies on the machine see. The launcher, the plugin's box and the box of each
// command hold a lock on it, so it counts until the last of them has ended, whatever the plugin was
// started with since and whether a launcher runs.
type given struct {
	Body    string   `json:"body"`
	Plugin  string   `json:"plugin"`
	Sources []source `json:"sources"`

	file *os.File
}

func (g *given) close() { _ = g.file.Close() }

// share returns the lock for one more box.
func (g *given) share() (*os.File, error) {
	fd, err := unix.FcntlInt(g.file.Fd(), unix.F_DUPFD_CLOEXEC, 0)
	if err != nil {
		return nil, fmt.Errorf("hold what the plugin was given: %w", err)
	}
	return os.NewFile(uintptr(fd), g.file.Name()), nil
}

// check refuses what is not what the plugin was started with. sources are of files that are open, and
// these are what is mounted, so nothing can change between this look and the mount.
func (g *given) check(sources []source) error {
	for _, s := range sources {
		if !slices.Contains(g.Sources, s) {
			return fmt.Errorf("%s leads to %s now, and not to what it did when %s was started: start that again", s.Path, s.Real, g.Plugin)
		}
	}
	return nil
}

// sourcesNow are what a plugin's box and those of its commands name of the machine, by what it leads to
// now.
func sourcesNow(start *launcherv1alpha1.StartPlugin) []source {
	var out []source
	add := func(path string, writable bool) {
		real, err := filepath.EvalSymlinks(path)
		if err != nil {
			real = path
		}
		out = append(out, source{Path: path, Real: real, Writable: writable})
	}
	for _, b := range []*corev1alpha1.Box{start.GetBox(), start.GetCommandBox()} {
		for _, folder := range b.GetFolders() {
			if folder.GetSource() != "" {
				add(folder.GetSource(), folder.GetWritable())
			}
		}
		for _, socket := range b.GetSockets() {
			add(socket.GetSource(), false)
		}
	}
	return out
}

// givenName names the file of one start of a plugin among those of all bodies.
func (l *service) givenName(start *launcherv1alpha1.StartPlugin) string {
	sum := sha256.Sum256([]byte(l.body + "\x00" + start.GetPlugin() + "\x00" + start.GetInstance()))
	return hex.EncodeToString(sum[:])
}

func (l *service) newGiven(start *launcherv1alpha1.StartPlugin, sources []source) *given {
	return &given{Body: filepath.Base(l.body), Plugin: start.GetPlugin(), Sources: sources}
}

func (m machine) given() string { return filepath.Join(m.folder, "given") }

// give keeps what a start gets, unless one box could then say what another one gets: by a link that it
// puts at the place of a folder or a socket. sources are of files that are open already.
func (m machine) give(name string, g *given) error {
	guard, err := m.guard()
	if err != nil {
		return err
	}
	defer guard.Close()
	if err := m.checkGiven(g); err != nil {
		return err
	}
	return m.keep(name, g)
}

// takeUp returns what a plugin was given that runs already.
func (m machine) takeUp(name string, otherwise *given) (*given, error) {
	guard, err := m.guard()
	if err != nil {
		return nil, err
	}
	defer guard.Close()
	g, err := m.readGiven(name)
	if errors.Is(err, fs.ErrNotExist) {
		// Someone deleted it. What runs has its folders all the same.
		return otherwise, m.keep(name, otherwise)
	}
	if err != nil {
		return nil, err
	}
	g.file, err = m.lock(filepath.Join("given", name), unix.LOCK_SH)
	return g, err
}

// keep writes g and takes its lock. The caller holds the guard.
func (m machine) keep(name string, g *given) error {
	if err := m.noteWritten(g); err != nil {
		return err
	}
	content, err := json.Marshal(g)
	if err != nil {
		return err
	}
	if err := errors.Join(os.MkdirAll(m.given(), 0o700), writeWhole(filepath.Join(m.given(), name), content)); err != nil {
		return err
	}
	g.file, err = m.lock(filepath.Join("given", name), unix.LOCK_SH)
	return err
}

func (m machine) readGiven(name string) (*given, error) {
	path := filepath.Join(m.given(), name)
	content, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	g := &given{}
	if err := json.Unmarshal(content, g); err != nil {
		return nil, fmt.Errorf("what a plugin was given, %s: %w", path, err)
	}
	return g, nil
}

// drop deletes the file of a start of which nothing runs. It reports whether it is gone.
func (m machine) drop(name string, wait time.Duration) (bool, error) {
	for until := time.Now().Add(wait); ; time.Sleep(10 * time.Millisecond) {
		f, err := m.lock(filepath.Join("given", name), unix.LOCK_EX|unix.LOCK_NB)
		if err == nil {
			return true, errors.Join(os.Remove(f.Name()), f.Close())
		}
		if !errors.Is(err, unix.EWOULDBLOCK) {
			return false, err
		}
		if !time.Now().Before(until) {
			return false, nil
		}
	}
}

// checkGiven compares g with itself, with all that runs, with the programs of the other bodies, and with
// what boxes wrote before.
func (m machine) checkGiven(g *given) error {
	if err := conflict(g, g); err != nil {
		return err
	}
	if err := m.eachGiven(func(other *given) error {
		if err := conflict(other, g); err != nil {
			return err
		}
		return conflict(g, other)
	}); err != nil {
		return err
	}
	if err := m.checkPrograms(g); err != nil {
		return err
	}
	if err := m.checkWritten(g); err != nil {
		return err
	}
	// The files were opened before all that, and a box that has ended since may have changed until then
	// what a name leads to. From here on none can.
	for _, s := range g.Sources {
		if real, err := filepath.EvalSymlinks(s.Path); err != nil {
			return err
		} else if real != s.Real {
			return fmt.Errorf("%s led to %s a moment ago, and leads to %s now", s.Path, s.Real, real)
		}
	}
	return nil
}

// eachGiven looks at what each start was given of which something runs, and returns the first refusal.
func (m machine) eachGiven(look func(*given) error) error {
	files, err := os.ReadDir(m.given())
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	for _, file := range files {
		if gone, err := m.drop(file.Name(), 0); err != nil {
			return err
		} else if gone {
			continue
		}
		other, err := m.readGiven(file.Name())
		if err != nil {
			return err
		}
		refused := look(other)
		if refused == nil {
			continue
		}
		if gone, err := m.drop(file.Name(), lateRelease); err != nil || !gone {
			return errors.Join(refused, err)
		}
	}
	return nil
}

// conflict says why a box of writer could say what one of reader gets, nil when none can.
func conflict(writer, reader *given) error {
	for _, outer := range writer.Sources {
		if !outer.Writable {
			continue
		}
		f, err := openWritten(outer.Real)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		for _, inner := range reader.Sources {
			in, err := leads(f, inner.Path)
			if err == nil && in {
				err = fmt.Errorf("%s, for %s of %s, leads through %s, where a box of %s of %s may write and so could put another folder at its place",
					inner.Path, reader.Plugin, reader.Body, outer.Real, writer.Plugin, writer.Body)
			}
			if err != nil {
				return errors.Join(err, f.Close())
			}
		}
		if err := f.Close(); err != nil {
			return err
		}
	}
	return nil
}

// openWritten opens a folder that a box could write in, also when a person moved it and left a link.
func openWritten(path string) (*os.File, error) {
	real, err := filepath.EvalSymlinks(path)
	if err != nil {
		return nil, err
	}
	return openBehindNoLink(real)
}

// written is the list of all folders of the machine that a box could ever write in.
func (m machine) written() (string, []string, error) {
	path := filepath.Join(m.folder, "written")
	content, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return path, nil, nil
	}
	if err != nil {
		return path, nil, err
	}
	var out []string
	if err := json.Unmarshal(content, &out); err != nil {
		return path, nil, fmt.Errorf("the folders that boxes wrote in, %s: %w", path, err)
	}
	return path, out, nil
}

func (m machine) noteWritten(g *given) error {
	path, folders, err := m.written()
	if err != nil {
		return err
	}
	known := len(folders)
	for _, s := range g.Sources {
		if s.Writable && !slices.Contains(folders, s.Real) {
			folders = append(folders, s.Real)
		}
	}
	if len(folders) == known {
		return nil
	}
	content, err := json.Marshal(folders)
	if err != nil {
		return err
	}
	return writeWhole(path, content)
}

// checkWritten refuses a name that passes a link in a folder that a box could write in, also when that
// box has ended: it may have put the link there.
func (m machine) checkWritten(g *given) error {
	_, folders, err := m.written()
	if err != nil {
		return err
	}
	for _, folder := range folders {
		f, err := openWritten(folder)
		if err != nil {
			// What cannot be opened is on the way to nothing that could be.
			continue
		}
		for _, s := range g.Sources {
			link, err := linkIn(f, s.Path)
			if err == nil && link != "" {
				err = fmt.Errorf("%s passes the link %s, which a box could have put there: name the place itself that is meant", s.Path, link)
			}
			if err != nil {
				return errors.Join(err, f.Close())
			}
		}
		if err := f.Close(); err != nil {
			return err
		}
	}
	return nil
}
