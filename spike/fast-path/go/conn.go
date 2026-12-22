package main

import "net"

// conn makes a net.Conn of an inherited descriptor, so reads wait in the runtime's poller
// as a real plugin's would.
func conn(fd string) net.Conn {
	f := fdFile(fd)
	c, err := net.FileConn(f)
	check(err)
	f.Close()
	return c
}
