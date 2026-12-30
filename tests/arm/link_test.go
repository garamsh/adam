//go:build linux

package arm_test

import (
	"net"
	"os"
	"path/filepath"
	"sync"
	"testing"

	"github.com/stretchr/testify/require"
)

// link is a socket in a folder of its own that leads to the core's, and that a test can cut.
type link struct {
	to string
	// passes is held by each write, and by a test for as long as the link stands still.
	passes sync.RWMutex

	mu    sync.Mutex
	down  bool
	held  bool
	conns map[net.Conn]struct{}
}

func newLink(t *testing.T, folder, to string) *link {
	t.Helper()
	require.NoError(t, os.Mkdir(folder, 0o700))
	listener, err := net.Listen("unix", filepath.Join(folder, "body.sock"))
	require.NoError(t, err)
	l := &link{to: to, conns: map[net.Conn]struct{}{}}
	var serving sync.WaitGroup
	serving.Go(func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			serving.Go(func() { l.serve(conn) })
		}
	})
	t.Cleanup(func() {
		_ = listener.Close()
		l.goOn()
		l.cut()
		serving.Wait()
	})
	return l
}

func (l *link) serve(conn net.Conn) {
	defer conn.Close()
	core, err := net.Dial("unix", l.to)
	if err != nil {
		return
	}
	defer core.Close()
	if !l.add(conn) {
		return
	}
	defer l.remove(conn)
	var back sync.WaitGroup
	back.Go(func() {
		l.pass(conn, core)
		_ = conn.Close()
	})
	l.pass(core, conn)
	_ = core.Close()
	back.Wait()
}

// add keeps a connection for a cut, and says whether the link is there.
func (l *link) add(conn net.Conn) bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.down {
		return false
	}
	l.conns[conn] = struct{}{}
	return true
}

func (l *link) remove(conn net.Conn) {
	l.mu.Lock()
	defer l.mu.Unlock()
	delete(l.conns, conn)
}

func (l *link) pass(to, from net.Conn) {
	buffer := make([]byte, 32<<10)
	for {
		n, err := from.Read(buffer)
		if err != nil {
			return
		}
		l.passes.RLock()
		_, err = to.Write(buffer[:n])
		l.passes.RUnlock()
		if err != nil {
			return
		}
	}
}

// cut ends every connection and lets none through until mend.
func (l *link) cut() {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.down = true
	for conn := range l.conns {
		_ = conn.Close()
	}
}

func (l *link) mend() {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.down = false
}

// hold keeps back all that is sent, and ends no connection, until goOn.
func (l *link) hold() {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.passes.Lock()
	l.held = true
}

func (l *link) goOn() {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.held {
		l.held = false
		l.passes.Unlock()
	}
}
