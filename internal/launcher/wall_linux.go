package launcher

import (
	"bufio"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"golang.org/x/sys/unix"
)

// openBehindNoLink opens a path only for its place, and only when no link is in it.
func openBehindNoLink(path string) (*os.File, error) {
	fd, err := unix.Openat2(unix.AT_FDCWD, path, &unix.OpenHow{Flags: unix.O_PATH | unix.O_CLOEXEC, Resolve: unix.RESOLVE_NO_SYMLINKS})
	if err != nil {
		return nil, fmt.Errorf("open %s: %w", path, err)
	}
	return os.NewFile(uintptr(fd), path), nil
}

// place is where something is on its file system, whatever path it is mounted at.
type place struct {
	device string
	path   string
}

type mount struct {
	id    uint64
	point string
	place place
}

// touches reports whether what f is, with all that is mounted below it, is, holds or is in the file or
// folder at a path without links. The same folder may be mounted at a second path, so the file systems' own paths are compared.
func touches(f *os.File, other string) (bool, error) { return compare(f, other, overlap) }

// holds reports whether the folder at a path without links is f, or in f or in what is mounted below it.
func holds(f *os.File, folder string) (bool, error) {
	return compare(f, folder, func(held, folder string) bool { return within(folder, held) })
}

// compare asks of f, and of all that is mounted below it, how it lies to what is at a path.
func compare(f *os.File, other string, lies func(held, other string) bool) (bool, error) {
	mounts, err := mountTable()
	if err != nil {
		return false, err
	}
	root, err := openBehindNoLink(other)
	if err != nil {
		return false, err
	}
	defer root.Close()
	forbidden, _, err := placeOf(root, mounts)
	if err != nil {
		return false, err
	}
	own, path, err := placeOf(f, mounts)
	if err != nil {
		return false, err
	}
	held := []place{own}
	for _, m := range mounts {
		if m.point != path && (path == "/" || strings.HasPrefix(m.point, path+"/")) {
			held = append(held, m.place)
		}
	}
	for _, p := range held {
		if p.device == forbidden.device && lies(p.path, forbidden.path) {
			return true, nil
		}
	}
	// Two file systems may show one folder, which their paths do not tell.
	return lies(path, other), nil
}

// placeOf finds the place of an open file and its path on the machine.
func placeOf(f *os.File, mounts []mount) (place, string, error) {
	path, err := os.Readlink(fmt.Sprintf("/proc/self/fd/%d", f.Fd()))
	if err != nil {
		return place{}, "", err
	}
	// Its own fdinfo is closed to a process that keeps its memory to itself, as the launcher does.
	var stat unix.Statx_t
	if err := unix.Statx(int(f.Fd()), "", unix.AT_EMPTY_PATH, unix.STATX_MNT_ID, &stat); err != nil {
		return place{}, "", fmt.Errorf("%s: %w", path, err)
	}
	for _, m := range mounts {
		if stat.Mask&unix.STATX_MNT_ID == 0 || m.id != stat.Mnt_id {
			continue
		}
		below, err := filepath.Rel(m.point, path)
		if err != nil {
			return place{}, "", err
		}
		return place{device: m.place.device, path: filepath.Join(m.place.path, below)}, path, nil
	}
	return place{}, "", fmt.Errorf("%s: it is not known where it is mounted", path)
}

func mountTable() ([]mount, error) {
	f, err := os.Open("/proc/self/mountinfo")
	if err != nil {
		return nil, err
	}
	defer f.Close()
	var out []mount
	lines := bufio.NewScanner(f)
	lines.Buffer(nil, 1<<20)
	for lines.Scan() {
		fields := strings.Fields(lines.Text())
		if len(fields) < 5 {
			return nil, errors.New("the table of mounts is not in the form the kernel documents")
		}
		id, err := strconv.ParseUint(fields[0], 10, 64)
		if err != nil {
			return nil, err
		}
		out = append(out, mount{id: id, point: unescaped(fields[4]), place: place{device: fields[2], path: unescaped(fields[3])}})
	}
	return out, lines.Err()
}

// unescaped reads the four characters that the kernel writes as octal numbers.
func unescaped(s string) string {
	return strings.NewReplacer(`\040`, " ", `\011`, "\t", `\012`, "\n", `\134`, `\`).Replace(s)
}
