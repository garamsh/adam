package launcher

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/garamsh/adam/internal/launcher/box"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

var errBodies = errors.New("it is, holds or is in the folder of the bodies, and what reaches a body's socket has every right on it")

// wall keeps the folders of the bodies out of every box.
type wall struct {
	// bodies is the folder that holds those of all bodies, with no link in its path.
	bodies string
	// named is that folder by the name that this launcher was given.
	named string
}

func newWall(body string) (wall, error) {
	bodies, err := filepath.EvalSymlinks(filepath.Dir(body))
	if err != nil {
		return wall{}, fmt.Errorf("the folder of the bodies: %w", err)
	}
	return wall{bodies: bodies, named: filepath.Dir(filepath.Clean(body))}, nil
}

// open opens a folder or a socket of a spec once, behind all links, and refuses one that breaks the
// rule. What is mounted is the open file, so it does not matter what its name leads to later.
func (w wall) open(source string, socket bool) (*os.File, error) {
	if !filepath.IsAbs(source) {
		return nil, fmt.Errorf("%s: not an absolute path", source)
	}
	real, err := filepath.EvalSymlinks(source)
	if err != nil {
		return nil, err
	}
	f, err := openBehindNoLink(real)
	if err != nil {
		return nil, fmt.Errorf("%s: %w", source, err)
	}
	if err := w.check(f, socket); err != nil {
		return nil, errors.Join(fmt.Errorf("%s: %w", source, err), f.Close())
	}
	return f, nil
}

// openFolder opens a folder of a spec. One that a box may write in holds none of the programs.
func (w wall) openFolder(source string, writable bool, programs []Program) (*os.File, error) {
	f, err := w.open(source, false)
	if err != nil || !writable {
		return f, err
	}
	var held []string
	for _, program := range programs {
		holds, err := touches(f, program.Path)
		if errors.Is(err, fs.ErrNotExist) {
			// Moved away for the moment, as an update does. What is put at its place would run next.
			holds, err = overlap(f.Name(), program.Path), nil
		}
		if err != nil {
			return nil, errors.Join(fmt.Errorf("%s: %w", source, err), f.Close())
		}
		if holds {
			held = append(held, program.Of)
		}
	}
	if len(held) > 0 {
		err := fmt.Errorf("%s: a box may not write in the folder that holds the program of %s, which runs in no box", source, strings.Join(held, " and of "))
		return nil, errors.Join(err, f.Close())
	}
	return f, nil
}

func (w wall) check(f *os.File, socket bool) error {
	info, err := f.Stat()
	if err != nil {
		return err
	}
	if socket && info.Mode().Type() != os.ModeSocket {
		return errors.New("not a socket")
	}
	if !socket && !info.IsDir() {
		return errors.New("not a folder")
	}
	touches, err := touches(f, w.bodies)
	if err != nil {
		return err
	}
	if touches {
		return errBodies
	}
	return nil
}

// overlap reports whether one path is the other or in it. Both are clean.
func overlap(a, b string) bool {
	in := func(a, b string) bool { return a == b || b == "/" || strings.HasPrefix(a, b+"/") }
	return in(a, b) || in(b, a)
}

// taken are the places in a box that a spec cannot put a folder at, in or over.
var taken = []string{"/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/etc", "/proc", "/dev", "/sys", runFolder}

// checkTargets refuses a folder at a place that a box has for something else. program is what runs in
// the box, empty when that is a command.
func (w wall) checkTargets(folders []*corev1alpha1.Folder, program string) error {
	for i, folder := range folders {
		target := folder.GetTarget()
		if !filepath.IsAbs(target) || filepath.Clean(target) != target || strings.Contains(target, "\x00") {
			return fmt.Errorf("%q is not a clean absolute path in a box", target)
		}
		for _, place := range taken {
			if overlap(target, place) {
				return fmt.Errorf("a folder cannot be put at %s, where every box has something else", target)
			}
		}
		if program != "" && overlap(target, program) {
			return fmt.Errorf("a folder cannot be put at %s, where the box has its program", target)
		}
		if overlap(target, w.bodies) || overlap(target, w.named) {
			return fmt.Errorf("a folder cannot be put at %s, the place of the folder of the bodies", target)
		}
		if target == "/tmp" || overlap(target, homeTarget) {
			return fmt.Errorf("a folder cannot be put at %s, which every box has for itself", target)
		}
		for _, other := range folders[:i] {
			// A box that may write in the outer one could swap the place of the inner one for a link.
			if overlap(target, other.GetTarget()) {
				return fmt.Errorf("a folder cannot be put at %s beside one at %s", target, other.GetTarget())
			}
		}
	}
	return nil
}

// mounts collects what one box holds, and closes the files after the start.
type mounts struct {
	list []box.Mount
	own  []*os.File
}

func (m *mounts) close() {
	for _, f := range m.own {
		_ = f.Close()
	}
}

func (m *mounts) add(target string, f *os.File, writable bool) {
	m.own = append(m.own, f)
	m.list = append(m.list, box.Mount{Target: target, File: f, Writable: writable})
}

// addOwn puts in something that the launcher made itself.
func (m *mounts) addOwn(target, source string, writable bool) error {
	f, err := openBehindNoLink(source)
	if err != nil {
		return err
	}
	m.add(target, f, writable)
	return nil
}

func (m *mounts) addData(target string, data []byte) {
	m.list = append(m.list, box.Mount{Target: target, Data: data})
}

// addFolders puts in the folders of a spec. program is as in checkTargets.
func (l *service) addFolders(m *mounts, folders []*corev1alpha1.Folder, program string) error {
	if err := l.wall.checkTargets(folders, program); err != nil {
		return err
	}
	programs, err := l.outside()
	if err != nil && slices.ContainsFunc(folders, func(f *corev1alpha1.Folder) bool { return f.GetWritable() && f.GetSource() != "" }) {
		return err
	}
	for _, folder := range folders {
		if folder.GetSource() == "" {
			if err := l.makeAgentFolder(); err != nil {
				return err
			}
			if err := m.addOwn(folder.GetTarget(), l.at.made(), folder.GetWritable()); err != nil {
				return err
			}
			continue
		}
		f, err := l.wall.openFolder(folder.GetSource(), folder.GetWritable(), programs)
		if err != nil {
			return fmt.Errorf("a folder for the box: %w", err)
		}
		m.add(folder.GetTarget(), f, folder.GetWritable())
	}
	return nil
}

// addMachine puts in the files of /etc that the launcher writes itself.
func (m *mounts) addMachine() {
	uid, gid := os.Getuid(), os.Getgid()
	m.addData("/etc/passwd", fmt.Appendf(nil, "agent:x:%d:%d:agent:%s:/bin/sh\n", uid, gid, homeTarget))
	m.addData("/etc/group", fmt.Appendf(nil, "agent:x:%d:\n", gid))
	m.addData("/etc/hosts", []byte("127.0.0.1 localhost\n::1 localhost\n"))
	m.addData("/etc/nsswitch.conf", []byte("passwd: files\ngroup: files\nhosts: files\n"))
}

// addOpening puts in the door of a box.
func (m *mounts) addOpening(opening *Opening) error {
	if opening == nil {
		return nil
	}
	if err := m.addOwn(gatewayTarget, opening.Folder, false); err != nil {
		return fmt.Errorf("the folder of the gateway's socket: %w", err)
	}
	if len(opening.CA) > 0 {
		m.addData(caTarget, trusted(opening.CA))
	}
	return nil
}
