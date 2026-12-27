package box

import (
	"io"
	"net"
	"sync"
)

// forward passes each connection of listener on to the Unix socket at path, until listener closes.
func forward(listener net.Listener, path string) {
	for {
		conn, err := listener.Accept()
		if err != nil {
			return
		}
		go join(conn, path)
	}
}

type halfCloser interface {
	net.Conn
	CloseWrite() error
}

func join(conn net.Conn, path string) {
	defer conn.Close()
	other, err := net.Dial("unix", path)
	if err != nil {
		return
	}
	defer other.Close()
	near, ok := conn.(halfCloser)
	if !ok {
		return
	}
	far, ok := other.(halfCloser)
	if !ok {
		return
	}
	var both sync.WaitGroup
	for _, way := range [2][2]halfCloser{{near, far}, {far, near}} {
		both.Go(func() {
			// Either side may break off. The other then sees the end of what it reads.
			_, _ = io.Copy(way[0], way[1])
			_ = way[0].CloseWrite()
		})
	}
	both.Wait()
}
