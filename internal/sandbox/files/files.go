//go:build unix

// Package files does the actions of the kind `files` on the folders of a unit. Commands of the agent
// change the same folders at the same time, so a path is walked part by part from an open folder, and
// what a part is decided to be is what is used.
package files

import (
	"errors"
	"fmt"
	"os"
	"path"
	"strings"

	"golang.org/x/sys/unix"

	filesv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

const (
	// MaxContent is the most bytes of one read or write.
	MaxContent = 8 << 20
	// maxListed and maxListedBytes limit what one list or search returns.
	maxListed      = 10_000
	maxListedBytes = 8 << 20
)

// Files is the folders of one unit.
type Files struct {
	folder string
	roots  []root
}

// root is a folder that the unit was given.
type root struct {
	path     string
	writable bool
}

// New returns the files of a unit.
func New(unit *launcherv1alpha1.Unit) *Files {
	f := &Files{folder: path.Clean(unit.GetFolder()), roots: []root{{path: path.Clean(unit.GetOutputs())}}}
	for _, folder := range unit.GetFolders() {
		f.roots = append(f.roots, root{path: path.Clean(folder.GetTarget()), writable: folder.GetWritable()})
	}
	return f
}

// Failure is why an action failed. Nothing was changed.
type Failure struct {
	Detail  *filesv1alpha1.Failure
	Message string
}

func (f *Failure) Error() string { return f.Message }

// InvalidError is an action that the kind does not allow.
type InvalidError string

func (e InvalidError) Error() string { return string(e) }

func failed(reason filesv1alpha1.FailureReason, format string, args ...any) error {
	return &Failure{Detail: &filesv1alpha1.Failure{Reason: reason}, Message: fmt.Sprintf(format, args...)}
}

func otherContent(digest []byte, message string) error {
	return &Failure{Detail: &filesv1alpha1.Failure{Reason: filesv1alpha1.FailureReason_FAILURE_REASON_OTHER_CONTENT, Digest: digest}, Message: message}
}

// failure turns what the system said into why the action failed.
func failure(name string, err error) error {
	var known *Failure
	if err == nil || errors.As(err, &known) {
		return err
	}
	reason := filesv1alpha1.FailureReason_FAILURE_REASON_UNSPECIFIED
	switch {
	case errors.Is(err, unix.ENOENT):
		reason = filesv1alpha1.FailureReason_FAILURE_REASON_NOT_FOUND
	case errors.Is(err, unix.ENOTDIR), errors.Is(err, unix.EISDIR), errors.Is(err, unix.ENXIO):
		reason = filesv1alpha1.FailureReason_FAILURE_REASON_WRONG_TYPE
	case errors.Is(err, unix.EACCES), errors.Is(err, unix.EPERM), errors.Is(err, unix.EROFS):
		reason = filesv1alpha1.FailureReason_FAILURE_REASON_NO_RIGHT
	case errors.Is(err, unix.ENOSPC), errors.Is(err, unix.EDQUOT):
		reason = filesv1alpha1.FailureReason_FAILURE_REASON_NO_ROOM
	}
	return failed(reason, "%s: %v", name, err)
}

// place is where a path leads: a root and the parts below it.
type place struct {
	root  root
	parts []string
}

func (p place) String() string { return path.Join(append([]string{p.root.path}, p.parts...)...) }

// find says where a path leads by its words alone.
func (f *Files) find(name string) (place, error) {
	full := name
	if !path.IsAbs(name) {
		full = f.folder + "/" + name
	}
	var parts []string
	for part := range strings.SplitSeq(full, "/") {
		switch {
		case part == "." || part == ".." || strings.ContainsRune(part, 0):
			return place{}, failed(filesv1alpha1.FailureReason_FAILURE_REASON_NO_RIGHT, "%q: a path has no part `.` or `..` and no zero byte", name)
		case part != "":
			parts = append(parts, part)
		}
	}
	whole := "/" + strings.Join(parts, "/")
	best, found := root{}, false
	for _, r := range f.roots {
		inside := whole == r.path || strings.HasPrefix(whole, strings.TrimSuffix(r.path, "/")+"/")
		if inside && (!found || len(r.path) > len(best.path)) {
			best, found = r, true
		}
	}
	if !found {
		return place{}, failed(filesv1alpha1.FailureReason_FAILURE_REASON_NO_RIGHT, "%s is outside the folders of this unit", whole)
	}
	below := strings.Trim(strings.TrimPrefix(whole, best.path), "/")
	if below == "" {
		return place{root: best}, nil
	}
	return place{root: best, parts: strings.Split(below, "/")}, nil
}

// change is find for an action that changes something.
func (f *Files) change(name string) (place, error) {
	p, err := f.find(name)
	if err != nil {
		return p, err
	}
	if !p.root.writable {
		return p, failed(filesv1alpha1.FailureReason_FAILURE_REASON_NO_RIGHT, "%s can only be read", p.root.path)
	}
	if len(p.parts) == 0 {
		return p, failed(filesv1alpha1.FailureReason_FAILURE_REASON_WRONG_TYPE, "%s is a folder", p)
	}
	return p, nil
}

// open opens the folder that holds the last part of a place, or the place itself when whole is set. With
// make it makes the folders that are not there. The error is ENOENT when one is missing.
func (p place) open(whole, make bool) (*os.File, error) {
	fd, err := unix.Open(p.root.path, openFolder, 0)
	if err != nil {
		return nil, fmt.Errorf("open %s: %w", p.root.path, err)
	}
	dir := os.NewFile(uintptr(fd), p.root.path)
	parts := p.parts
	if !whole && len(parts) > 0 {
		parts = parts[:len(parts)-1]
	}
	for _, part := range parts {
		next, err := step(dir, part, make)
		_ = dir.Close()
		if err != nil {
			return nil, err
		}
		dir = next
	}
	return dir, nil
}

// step opens a folder in an open folder.
func step(dir *os.File, name string, make bool) (*os.File, error) {
	for {
		info, err := look(dir, name)
		if errors.Is(err, unix.ENOENT) && make {
			if err := unix.Mkdirat(int(dir.Fd()), name, 0o777); err != nil && !errors.Is(err, unix.EEXIST) {
				return nil, err
			}
			if err := syncFolder(dir); err != nil {
				return nil, err
			}
			continue
		}
		if err != nil {
			return nil, err
		}
		if info.Mode&unix.S_IFMT != unix.S_IFDIR {
			return nil, failed(filesv1alpha1.FailureReason_FAILURE_REASON_WRONG_TYPE, "%s is not a folder", path.Join(dir.Name(), name))
		}
		fd, err := unix.Openat(int(dir.Fd()), name, openFolder|unix.O_NOFOLLOW, 0)
		if errors.Is(err, unix.ELOOP) || errors.Is(err, unix.ENOTDIR) || (errors.Is(err, unix.ENOENT) && make) {
			// It was replaced since it was looked at.
			continue
		}
		if err != nil {
			return nil, err
		}
		return os.NewFile(uintptr(fd), path.Join(dir.Name(), name)), nil
	}
}

// look says what a name in an open folder is. A symbolic link is a failure that says where it leads.
func look(dir *os.File, name string) (unix.Stat_t, error) {
	var info unix.Stat_t
	if err := unix.Fstatat(int(dir.Fd()), name, &info, unix.AT_SYMLINK_NOFOLLOW); err != nil {
		return info, err
	}
	if info.Mode&unix.S_IFMT != unix.S_IFLNK {
		return info, nil
	}
	to := make([]byte, unix.PathMax)
	n, err := unix.Readlinkat(int(dir.Fd()), name, to)
	if err != nil {
		return info, err
	}
	leadsTo := string(to[:n])
	if !path.IsAbs(leadsTo) {
		leadsTo = path.Join(dir.Name(), leadsTo)
	}
	return info, &Failure{
		Detail:  &filesv1alpha1.Failure{Reason: filesv1alpha1.FailureReason_FAILURE_REASON_LINK, LeadsTo: strings.ToValidUTF8(leadsTo, "\uFFFD")},
		Message: fmt.Sprintf("%s is a symbolic link to %s", path.Join(dir.Name(), name), leadsTo),
	}
}

// openFile opens the regular file that a name in an open folder is.
func openFile(dir *os.File, name string) (*os.File, unix.Stat_t, error) {
	for {
		info, err := look(dir, name)
		if err != nil {
			return nil, info, err
		}
		if info.Mode&unix.S_IFMT != unix.S_IFREG {
			return nil, info, failed(filesv1alpha1.FailureReason_FAILURE_REASON_WRONG_TYPE, "%s is not a file", path.Join(dir.Name(), name))
		}
		// A pipe that took its place meanwhile does not hold up the open.
		fd, err := unix.Openat(int(dir.Fd()), name, unix.O_RDONLY|unix.O_NOFOLLOW|unix.O_NONBLOCK|unix.O_CLOEXEC, 0)
		if errors.Is(err, unix.ELOOP) {
			continue
		}
		if err != nil {
			return nil, info, err
		}
		file := os.NewFile(uintptr(fd), path.Join(dir.Name(), name))
		if err := unix.Fstat(fd, &info); err != nil {
			_ = file.Close()
			return nil, info, err
		}
		if info.Mode&unix.S_IFMT != unix.S_IFREG {
			_ = file.Close()
			continue
		}
		return file, info, nil
	}
}
