// Command forward carries TCP connections on to Unix sockets. tests/reach runs it in a container, which
// gives the fakes of this machine an address that is not the machine's own: a gateway opens none of
// those.
package main

import (
	"fmt"
	"io"
	"net"
	"os"
	"strings"
)

// Each argument is `<listen address>=<socket path>`.
func main() {
	for _, argument := range os.Args[1:] {
		at, to, found := strings.Cut(argument, "=")
		if !found {
			fail(fmt.Errorf("%q is not <listen address>=<socket path>", argument))
		}
		listener, err := net.Listen("tcp", at)
		if err != nil {
			fail(err)
		}
		go serve(listener, to)
	}
	select {}
}

func serve(listener net.Listener, to string) {
	for {
		from, err := listener.Accept()
		if err != nil {
			fail(err)
		}
		go carry(from, to)
	}
}

func carry(from net.Conn, to string) {
	defer from.Close()
	out, err := net.Dial("unix", to)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		return
	}
	defer out.Close()
	// Either end closing ends both.
	ended := make(chan struct{}, 2)
	for _, way := range [][2]net.Conn{{from, out}, {out, from}} {
		go func() {
			_, _ = io.Copy(way[0], way[1])
			ended <- struct{}{}
		}()
	}
	<-ended
}

func fail(err error) {
	fmt.Fprintln(os.Stderr, err)
	os.Exit(1)
}
