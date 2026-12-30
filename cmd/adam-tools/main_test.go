//go:build unix

package main

import (
	"bytes"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/structpb"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

// A core that stops answers no hello, so a connection that has just started is asked to end before it
// has its welcome.
func TestThePluginEndsWhenItIsAskedToBeforeItsWelcome(t *testing.T) {
	program := filepath.Join(t.TempDir(), "adam-tools")
	output, err := exec.CommandContext(t.Context(), "go", "build", "-o", program, ".").CombinedOutput()
	require.NoError(t, err, "%s", output)
	settings, err := structpb.NewStruct(map[string]any{"url": "http://tools.invalid/mcp"})
	require.NoError(t, err)
	info, err := proto.Marshal(&pluginv1alpha1.StartInfo{Plugin: "web", Settings: settings})
	require.NoError(t, err)
	core, main := sockets(t)
	_, halt := sockets(t)
	said := &bytes.Buffer{}
	plugin := exec.CommandContext(t.Context(), program)
	plugin.Stderr = said
	plugin.ExtraFiles = []*os.File{main, halt, pipe(t, info), pipe(t, nil)}
	require.NoError(t, plugin.Start())
	hello := &pluginv1alpha1.PluginToCore{}
	require.NoError(t, frame.Read(core, hello))
	require.NotNil(t, hello.GetHello())

	asked := time.Now()
	require.NoError(t, plugin.Process.Signal(syscall.SIGTERM))

	assert.NoError(t, plugin.Wait(), "%s", said)
	assert.Less(t, time.Since(asked), 3*time.Second)
}

// sockets returns the core's end of a socket and the plugin's.
func sockets(t *testing.T) (net.Conn, *os.File) {
	t.Helper()
	fds, err := unix.Socketpair(unix.AF_UNIX, unix.SOCK_STREAM, 0)
	require.NoError(t, err)
	unix.CloseOnExec(fds[0])
	unix.CloseOnExec(fds[1])
	ours, theirs := os.NewFile(uintptr(fds[0]), "core"), os.NewFile(uintptr(fds[1]), "plugin")
	t.Cleanup(func() { _ = theirs.Close() })
	conn, err := net.FileConn(ours)
	require.NoError(t, err)
	require.NoError(t, ours.Close())
	t.Cleanup(func() { _ = conn.Close() })
	require.NoError(t, conn.SetDeadline(time.Now().Add(20*time.Second)))
	return conn, theirs
}

// pipe returns a file that holds data and then ends.
func pipe(t *testing.T, data []byte) *os.File {
	t.Helper()
	from, to, err := os.Pipe()
	require.NoError(t, err)
	t.Cleanup(func() { _ = from.Close() })
	_, err = to.Write(data)
	require.NoError(t, err)
	require.NoError(t, to.Close())
	return from
}
