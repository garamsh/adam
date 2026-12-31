package wrapper_test

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"io"
	"log/slog"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/launcher/cluster"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// Where a container of these tests has what a Pod's would.
const (
	programPath = "/run/adam/bin/program"
	launcherAt  = "/run/adam/launcher"
	keyPath     = "/run/adam/keys/model"
	caPath      = "/run/adam/ca/ca.pem"
	gatewayPath = "/run/adam/gateway/gateway.sock"
	workPath    = "/srv/work"
	readPath    = "/srv/read"
)

// patience is for what takes a moment. Nothing waits that long when all is well.
const patience = 20 * time.Second

// pod stands for a Pod with one plugin container. Its containers share a network, the memory and the
// queues of this machine, as those of a Pod do.
type pod struct {
	t *testing.T
	// wrappers is the folder of the launcher, and files holds what is mounted into the container.
	wrappers, files string
	service         *cluster.Service
	ended           chan *launcherv1alpha1.PluginEnded
	container       *exec.Cmd
	// flags are what the wrapper is told beside its plugin and socket.
	flags []string
	// options are more of bubblewrap's.
	options []string
	extra   []*os.File
	// said is what the container wrote. It is whole when the container ended.
	said   bytes.Buffer
	starts int
}

// PluginEnded takes an event.
func (p *pod) PluginEnded(ended *launcherv1alpha1.PluginEnded) { p.ended <- ended }

// BoxChanged is never called.
func (p *pod) BoxChanged(*launcherv1alpha1.BoxState) { p.t.Error("a cluster has no box of commands") }

func newPod(t *testing.T) *pod {
	t.Helper()
	// The path of a socket is short.
	folder, err := os.MkdirTemp("", "pod")
	require.NoError(t, err)
	t.Cleanup(func() { _ = os.RemoveAll(folder) })
	p := &pod{
		t: t, wrappers: filepath.Join(folder, "w"), files: filepath.Join(folder, "f"), ended: make(chan *launcherv1alpha1.PluginEnded, 8),
		flags: []string{"--key", "model=" + keyPath, "--ca", caPath, "--gateway", gatewayPath},
	}
	for _, name := range []string{"w/hands", "f/keys", "f/ca", "f/gateway", "f/sockets", "f/work", "f/read", "f/other"} {
		require.NoError(t, os.MkdirAll(filepath.Join(folder, name), 0o700))
	}
	p.fill()
	return p
}

// fill puts into the folders what a Pod would have there.
func (p *pod) fill() {
	p.t.Helper()
	for name, content := range map[string]string{"keys/model": "the-key\n", "ca/ca.pem": "a CA", "read/file": "read", "other/file": "other"} {
		// The containers of a Pod share a group, and not a user.
		require.NoError(p.t, os.WriteFile(filepath.Join(p.files, name), []byte(content), 0o640))
	}
	for _, name := range []string{"gateway/gateway.sock", "sockets/node"} {
		listener, err := net.Listen("unix", filepath.Join(p.files, name))
		require.NoError(p.t, err)
		p.t.Cleanup(func() { _ = listener.Close() })
		require.NoError(p.t, os.Chmod(filepath.Join(p.files, name), 0o660))
	}
}

// command runs this program with arguments as the first process of the container.
func (p *pod) command(arguments ...string) *exec.Cmd {
	p.t.Helper()
	self, err := os.Executable()
	require.NoError(p.t, err)
	options := []string{"--unshare-user", "--unshare-pid", "--as-pid-1", "--die-with-parent", "--cap-drop", "ALL"}
	for _, path := range image() {
		options = append(options, "--ro-bind", path, path)
	}
	options = append(options, "--proc", "/proc", "--dev", "/dev", "--bind", "/dev/shm", "/dev/shm", "--tmpfs", "/tmp",
		"--ro-bind", self, programPath, "--ro-bind", filepath.Join(p.wrappers, "hands"), launcherAt)
	mounts := map[string]string{"sockets": "/run/adam/sockets", "read": readPath}
	for name, path := range map[string]string{"keys": keyPath, "ca": caPath, "gateway": gatewayPath} {
		// What the wrapper is not told of it does not have either.
		if slices.ContainsFunc(p.flags, func(flag string) bool { return strings.HasSuffix(flag, path) }) {
			mounts[name] = filepath.Dir(path)
		}
	}
	for name, target := range mounts {
		options = append(options, "--ro-bind", filepath.Join(p.files, name), target)
	}
	options = append(options, "--bind", filepath.Join(p.files, "work"), workPath)
	options = append(append(append(options, p.options...), "--", programPath), arguments...)
	cmd := exec.Command("bwrap", options...)
	cmd.Stdout, cmd.Stderr = os.Stderr, io.MultiWriter(os.Stderr, &p.said)
	cmd.ExtraFiles = p.extra
	return cmd
}

// image are the folders of this machine that stand for an image.
func image() []string {
	return slices.DeleteFunc([]string{"/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc"}, func(path string) bool {
		_, err := os.Stat(path)
		return err != nil
	})
}

// startContainer starts the wrapper.
func (p *pod) startContainer() {
	p.t.Helper()
	p.container = p.command(append([]string{"wrapper", "--plugin", "hands", "--socket", filepath.Join(launcherAt, cluster.SocketName), "--image", strings.Join(image(), ",")}, p.flags...)...)
	require.NoError(p.t, p.container.Start())
	container := p.container
	p.t.Cleanup(func() {
		_ = container.Process.Kill()
		_ = container.Wait()
	})
}

// wait returns how the container ended by itself.
func (p *pod) wait() error {
	p.t.Helper()
	late := time.AfterFunc(patience, func() { _ = p.container.Process.Kill() })
	err := p.container.Wait()
	require.True(p.t, late.Stop(), "the container does not end")
	return err
}

// startLauncher starts the launcher, which waits for the wrapper.
func (p *pod) startLauncher() {
	p.t.Helper()
	service, err := cluster.NewService(context.Background(), p.wrappers, slog.New(slog.NewTextHandler(os.Stderr, nil)))
	require.NoError(p.t, err)
	service.Tell(p)
	p.service = service
	p.t.Cleanup(func() { _ = service.Close() })
}

func (p *pod) start() {
	p.t.Helper()
	p.startContainer()
	p.startLauncher()
}

// order is a start of the plugin that runs a probe, with all that a box may have.
func (p *pod) order(probe ...string) *launcherv1alpha1.StartPlugin {
	p.t.Helper()
	p.starts++
	return &launcherv1alpha1.StartPlugin{
		Plugin: "hands", Instance: "start-" + strconv.Itoa(p.starts),
		Program: &corev1alpha1.Program{Path: programPath, Arguments: append([]string{"probe"}, probe...), Digest: ownDigest(p.t)},
		Box: &corev1alpha1.Box{
			Folders: []*corev1alpha1.Folder{{Target: workPath, Writable: true}, {Target: readPath}},
			Sockets: []*corev1alpha1.LocalSocket{{Name: "node"}},
			Hosts:   []string{"example.com:443"},
		},
	}
}

func ownDigest(t *testing.T) []byte {
	t.Helper()
	content, err := os.ReadFile("/proc/self/exe")
	require.NoError(t, err)
	sum := sha256.Sum256(content)
	return sum[:]
}

// core is the core's end of a plugin's main socket.
type core struct {
	t    *testing.T
	conn net.Conn
	from *bufio.Reader
}

// run starts a plugin and returns the core's end of its main socket.
func (p *pod) run(order *launcherv1alpha1.StartPlugin) (*core, error) {
	p.t.Helper()
	var ends []*os.File
	var c *core
	for i := range 2 {
		numbers, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM|syscall.SOCK_CLOEXEC, 0)
		require.NoError(p.t, err)
		near, far := os.NewFile(uintptr(numbers[0]), "core"), os.NewFile(uintptr(numbers[1]), "plugin")
		conn, err := net.FileConn(near)
		require.NoError(p.t, err)
		require.NoError(p.t, near.Close())
		p.t.Cleanup(func() { _ = conn.Close() })
		ends = append(ends, far)
		if i == 0 {
			require.NoError(p.t, conn.SetReadDeadline(time.Now().Add(patience)))
			c = &core{t: p.t, conn: conn, from: bufio.NewReader(conn)}
		}
	}
	err := p.service.StartPlugin(context.Background(), order, ends)
	for _, end := range ends {
		require.NoError(p.t, end.Close())
	}
	return c, err
}

// line is the next that the probe says.
func (c *core) line() string {
	c.t.Helper()
	line, err := c.from.ReadString('\n')
	require.NoError(c.t, err, "the plugin says nothing more")
	return line[:len(line)-1]
}

// rest are all lines until the probe and all it started have ended.
func (c *core) rest() []string {
	c.t.Helper()
	var out []string
	lines := bufio.NewScanner(c.from)
	for lines.Scan() {
		out = append(out, lines.Text())
	}
	require.NoError(c.t, lines.Err(), "a process of the plugin is left")
	return out
}

func (p *pod) nextEnd() *launcherv1alpha1.PluginEnded {
	p.t.Helper()
	select {
	case ended := <-p.ended:
		return ended
	case <-time.After(patience):
		require.FailNow(p.t, "nobody told the end of the plugin")
		return nil
	}
}
