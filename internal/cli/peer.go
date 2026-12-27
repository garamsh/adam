package cli

import (
	"fmt"
	"net"
	"time"
)

// howToEnd says how a person ends the program that answers on socket, which `adam` cannot do: it
// did not start it. A program that is stopped takes no `SIGTERM`, so the second command is named too.
func howToEnd(socket string) string {
	pid, err := peerOf(socket)
	if err != nil || pid <= 0 {
		return "end that program"
	}
	return fmt.Sprintf("end that program, process %d, with `kill %d`, or with `kill -9 %d` if it stays", pid, pid, pid)
}

func peerOf(socket string) (int, error) {
	conn, err := net.DialTimeout("unix", socket, time.Second)
	if err != nil {
		return 0, err
	}
	defer conn.Close()
	unixConn, ok := conn.(*net.UnixConn)
	if !ok {
		return 0, fmt.Errorf("%s is no Unix socket", socket)
	}
	raw, err := unixConn.SyscallConn()
	if err != nil {
		return 0, err
	}
	var pid int
	var peerErr error
	if err := raw.Control(func(fd uintptr) { pid, peerErr = listenerOf(int(fd)) }); err != nil {
		return 0, err
	}
	return pid, peerErr
}
