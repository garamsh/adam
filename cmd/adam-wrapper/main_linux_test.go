package main_test

import (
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

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

// pod makes what the programs of a Pod find: the launcher, and the image of the plugin hands.
func pod(t *testing.T) string {
	t.Helper()
	// The path of a socket is short.
	folder, err := os.MkdirTemp("", "pod")
	require.NoError(t, err)
	t.Cleanup(func() { _ = os.RemoveAll(folder) })
	// The image has the two programs and the places at which something is mounted.
	for _, name := range []string{
		"body", "wrappers/hands", "keys",
		"image/usr/bin", "image/proc", "image/dev", "image/tmp", "image/run/adam/launcher", "image/run/adam/keys",
	} {
		require.NoError(t, os.MkdirAll(filepath.Join(folder, name), 0o700))
	}
	require.NoError(t, os.WriteFile(filepath.Join(folder, "keys", "model"), []byte("the-key\n"), 0o600))
	for _, arguments := range [][]string{{folder, "../adam-launcher"}, {filepath.Join(folder, "image", "usr", "bin"), ".", "./testdata/plugin"}} {
		build := exec.Command("go", append([]string{"build", "-o"}, arguments...)...)
		build.Env = append(os.Environ(), "CGO_ENABLED=0")
		out, err := build.CombinedOutput()
		require.NoError(t, err, string(out))
	}
	return folder
}

func launcherOf(folder string) *exec.Cmd {
	return exec.Command(filepath.Join(folder, "adam-launcher"), "--dir", filepath.Join(folder, "body"), "--wrappers", filepath.Join(folder, "wrappers"))
}

// wrapperOf is the container of the plugin hands.
func wrapperOf(folder string) *exec.Cmd {
	return exec.Command("bwrap", "--unshare-user", "--unshare-pid", "--as-pid-1", "--die-with-parent", "--cap-drop", "ALL",
		"--ro-bind", filepath.Join(folder, "image"), "/", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp",
		"--ro-bind", filepath.Join(folder, "wrappers", "hands"), "/run/adam/launcher", "--ro-bind", filepath.Join(folder, "keys"), "/run/adam/keys",
		"--", "/usr/bin/adam-wrapper", "--plugin", "hands", "--socket", "/run/adam/launcher/launcher.sock", "--key", "model=/run/adam/keys/model")
}

// start runs a program until the test ends.
func start(t *testing.T, cmd *exec.Cmd) {
	t.Helper()
	require.NoError(t, cmd.Start())
	t.Cleanup(func() {
		_ = cmd.Process.Kill()
		_ = cmd.Wait()
	})
}

// TestPrograms_TheCoreStartsAPluginThroughLauncherAndWrapper runs both programs as a Pod does, with this
// test in the place of the core.
func TestPrograms_TheCoreStartsAPluginThroughLauncherAndWrapper(t *testing.T) {
	t.Parallel()
	folder := pod(t)
	launcher, wrapper := launcherOf(folder), wrapperOf(folder)
	for _, cmd := range []*exec.Cmd{launcher, wrapper} {
		cmd.Stdout, cmd.Stderr = os.Stderr, os.Stderr
		start(t, cmd)
	}
	var conn *net.UnixConn
	var err error
	require.Eventually(t, func() bool {
		conn, err = net.DialUnix("unix", nil, &net.UnixAddr{Name: filepath.Join(folder, "body", "launcher.sock"), Net: "unix"})
		return err == nil
	}, 20*time.Second, 20*time.Millisecond, "the launcher does not listen")
	defer conn.Close()
	require.NoError(t, conn.SetReadDeadline(time.Now().Add(20*time.Second)))
	var ends []*os.File
	for range 2 {
		numbers, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM|syscall.SOCK_CLOEXEC, 0)
		require.NoError(t, err)
		near, far := os.NewFile(uintptr(numbers[0]), "core"), os.NewFile(uintptr(numbers[1]), "plugin")
		defer near.Close()
		defer far.Close()
		ends = append(ends, far)
	}
	next := func() *launcherv1alpha1.LauncherToCore {
		m := &launcherv1alpha1.LauncherToCore{}
		require.NoError(t, frame.Read(conn, m))
		return m
	}

	require.NoError(t, descriptor.Write(conn, &launcherv1alpha1.CoreToLauncher{Id: 1, Request: &launcherv1alpha1.CoreToLauncher_StartPlugin{
		StartPlugin: &launcherv1alpha1.StartPlugin{Plugin: "hands", Instance: "first", Key: "model", Program: &corev1alpha1.Program{Path: "/usr/bin/plugin"}},
	}}, ends...))
	started := next()
	require.NotNil(t, started.GetPluginStarted(), "%v", started)
	assert.EqualValues(t, 1, started.GetId())
	ended := next().GetPluginEnded()
	assert.Equal(t, "first", ended.GetInstance())
	assert.EqualValues(t, 3, ended.GetEnd().GetExitStatus())

	// As a cluster stops a Pod: all at once.
	require.NoError(t, launcher.Process.Signal(unix.SIGTERM))
	require.NoError(t, launcher.Wait())
}
