package files

import (
	"os"

	"golang.org/x/sys/unix"
)

// openFolder opens a folder to walk through it.
const openFolder = unix.O_RDONLY | unix.O_DIRECTORY | unix.O_CLOEXEC

// changed is when the content or the rights of a file changed last.
func changed(info unix.Stat_t) unix.Timespec { return info.Ctim }

// syncFolder brings the names in a folder to the disk.
func syncFolder(dir *os.File) error { return unix.Fsync(int(dir.Fd())) }
