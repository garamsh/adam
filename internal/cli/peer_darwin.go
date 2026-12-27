package cli

import "golang.org/x/sys/unix"

// listenerOf is the process that listens on the far end of a connected Unix socket.
func listenerOf(fd int) (int, error) {
	return unix.GetsockoptInt(fd, unix.SOL_LOCAL, unix.LOCAL_PEERPID)
}
