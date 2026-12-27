package cli

import "golang.org/x/sys/unix"

// listenerOf is the process that listens on the far end of a connected Unix socket.
func listenerOf(fd int) (int, error) {
	peer, err := unix.GetsockoptUcred(fd, unix.SOL_SOCKET, unix.SO_PEERCRED)
	if err != nil {
		return 0, err
	}
	return int(peer.Pid), nil
}
