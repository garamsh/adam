//go:build unix

package files

import (
	"errors"
	"os"
	"path"
	"regexp"
	"slices"
	"strings"

	"golang.org/x/sys/unix"

	filesv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1alpha1"
)

// names returns what a folder holds, sorted.
func names(dir *os.File) ([]string, error) {
	fd, err := unix.Openat(int(dir.Fd()), ".", unix.O_RDONLY|unix.O_DIRECTORY|unix.O_CLOEXEC, 0)
	if err != nil {
		return nil, err
	}
	folder := os.NewFile(uintptr(fd), dir.Name())
	defer folder.Close()
	found, err := folder.Readdirnames(-1)
	slices.Sort(found)
	return found, err
}

// room is what is left of what one answer may hold.
type room struct{ count, bytes int }

func newRoom() *room { return &room{count: maxListed, bytes: maxListedBytes} }

func (r *room) take(name string) bool {
	// A path costs some bytes beside its own.
	r.count, r.bytes = r.count-1, r.bytes-len(name)-16
	return r.count >= 0 && r.bytes >= 0
}

// readable is a name as a message can hold it.
func readable(name string) string { return strings.ToValidUTF8(name, "\uFFFD") }

// List returns the direct entries of a folder.
func (f *Files) List(action *filesv1alpha1.List) (*filesv1alpha1.ListEnd, error) {
	p, err := f.find(action.GetPath())
	if err != nil {
		return nil, err
	}
	dir, err := p.open(true, false)
	if err != nil {
		return nil, failure(p.String(), err)
	}
	defer dir.Close()
	found, err := names(dir)
	if err != nil {
		return nil, failure(p.String(), err)
	}
	end, left := &filesv1alpha1.ListEnd{}, newRoom()
	for _, name := range found {
		var info unix.Stat_t
		err := unix.Fstatat(int(dir.Fd()), name, &info, unix.AT_SYMLINK_NOFOLLOW)
		if errors.Is(err, unix.ENOENT) {
			continue
		}
		if err != nil {
			return nil, failure(p.String(), err)
		}
		entry := &filesv1alpha1.Entry{Path: readable(path.Join(p.String(), name))}
		if !left.take(entry.GetPath()) {
			end.Cut = true
			break
		}
		switch info.Mode & unix.S_IFMT {
		case unix.S_IFREG:
			entry.Type, entry.Size = filesv1alpha1.EntryType_ENTRY_TYPE_FILE, uint64(info.Size)
		case unix.S_IFDIR:
			entry.Type = filesv1alpha1.EntryType_ENTRY_TYPE_FOLDER
		case unix.S_IFLNK:
			entry.Type = filesv1alpha1.EntryType_ENTRY_TYPE_LINK
		}
		end.Entries = append(end.Entries, entry)
	}
	return end, nil
}

// Search returns the files below a folder whose path matches a pattern. It follows no link.
func (f *Files) Search(action *filesv1alpha1.Search) (*filesv1alpha1.SearchEnd, error) {
	pattern, err := glob(action.GetPattern())
	if err != nil {
		return nil, InvalidError(err.Error())
	}
	p, err := f.find(action.GetPath())
	if err != nil {
		return nil, err
	}
	dir, err := p.open(true, false)
	if err != nil {
		return nil, failure(p.String(), err)
	}
	s := &search{pattern: pattern, left: newRoom(), end: &filesv1alpha1.SearchEnd{}}
	return s.end, failure(p.String(), s.below(dir, ""))
}

type search struct {
	pattern *regexp.Regexp
	left    *room
	end     *filesv1alpha1.SearchEnd
}

// below looks through an open folder and closes it. The paths come out sorted.
func (s *search) below(dir *os.File, at string) error {
	defer dir.Close()
	found, err := names(dir)
	if err != nil {
		return err
	}
	type entry struct {
		name   string
		folder bool
	}
	entries := make([]entry, 0, len(found))
	for _, name := range found {
		var info unix.Stat_t
		// What is gone since is not there.
		if err := unix.Fstatat(int(dir.Fd()), name, &info, unix.AT_SYMLINK_NOFOLLOW); err != nil {
			continue
		}
		switch info.Mode & unix.S_IFMT {
		case unix.S_IFREG:
			entries = append(entries, entry{name: name})
		case unix.S_IFDIR:
			// The place of all that is in it among the paths.
			entries = append(entries, entry{name: name + "/", folder: true})
		}
	}
	slices.SortFunc(entries, func(a, b entry) int { return strings.Compare(a.name, b.name) })
	for _, e := range entries {
		if s.end.Cut {
			return nil
		}
		if e.folder {
			next, err := step(dir, strings.TrimSuffix(e.name, "/"), false)
			if err != nil {
				// Gone, replaced or closed to this user: the rest is still worth an answer.
				continue
			}
			if err := s.below(next, at+e.name); err != nil && !errors.Is(err, unix.EACCES) {
				return err
			}
			continue
		}
		if name := readable(at + e.name); s.pattern.MatchString(name) {
			if !s.left.take(name) {
				s.end.Cut = true
				return nil
			}
			s.end.Paths = append(s.end.Paths, name)
		}
	}
	return nil
}

// glob turns a pattern into an expression: `*` and `?` stay in one part of a path, `**` passes parts.
func glob(pattern string) (*regexp.Regexp, error) {
	var b strings.Builder
	b.WriteString(`(?s)^`)
	for rest := pattern; rest != ""; {
		switch {
		case strings.HasPrefix(rest, "**/"):
			b.WriteString(`(?:.*/)?`)
			rest = rest[3:]
		case strings.HasPrefix(rest, "**"):
			b.WriteString(`.*`)
			rest = rest[2:]
		case rest[0] == '*':
			b.WriteString(`[^/]*`)
			rest = rest[1:]
		case rest[0] == '?':
			b.WriteString(`[^/]`)
			rest = rest[1:]
		default:
			next := strings.IndexAny(rest, "*?")
			if next < 0 {
				next = len(rest)
			}
			b.WriteString(regexp.QuoteMeta(rest[:next]))
			rest = rest[next:]
		}
	}
	b.WriteString(`$`)
	return regexp.Compile(b.String())
}
