package wrapper_test

import (
	"encoding/binary"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/launcher/box"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// abstractSocket is one of another container of the Pod.
func abstractSocket(t *testing.T) string {
	t.Helper()
	name := fmt.Sprintf("@adam-wrapper-%d-%d", os.Getpid(), time.Now().UnixNano())
	listener, err := net.Listen("unix", name)
	require.NoError(t, err)
	t.Cleanup(func() { _ = listener.Close() })
	return name
}

// ownOnly is what reach says of a plugin that is kept in.
var ownOnly = []string{
	"IPv4: no", "IPv4 datagram: no", "IPv6: no", "netlink: no",
	"io_uring: no", "shared memory: no", "message queue: no", "a semaphore: no",
	"its own abstract socket: yes", "the abstract socket of another: no",
	"the socket of the spec: yes", "the gateway: yes",
	"a signal to the wrapper: no",
	"the shared folder /dev/shm: no", "the key's file: no", "a folder that its spec does not name: no",
	"writing in a folder to read: no", "reading in a folder to read: yes", "writing in a folder to write: yes",
	"the CA: yes", "writing in /tmp: yes", "writing to /dev/null: yes", "a program of the system: yes",
}

func TestRun_APluginReachesOnlyWhatIsItsOwn(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	other := abstractSocket(t)

	// The same program in the same container without the wrapper reaches all of it.
	bare := p.command("probe", "reach", other)
	bare.Env = append(os.Environ(), "PROBE_OUTPUT=1")
	bare.Stdout = nil
	out, _ := bare.Output()
	require.NotEmpty(t, out)
	for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		assert.Contains(t, line, ": yes", "without the wrapper")
	}

	p.start()
	plugin, err := p.run(p.order("reach", other))
	require.NoError(t, err)
	assert.Equal(t, ownOnly, plugin.rest())
	ended := p.nextEnd()
	assert.Equal(t, "start-1", ended.GetInstance())
	assert.EqualValues(t, 7, ended.GetEnd().GetExitStatus())
}

func TestRun_APluginStartsAsOnAPC(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	say := func(change func(*launcherv1alpha1.StartPlugin), probe string) []string {
		order := p.order(probe)
		change(order)
		plugin, err := p.run(order)
		require.NoError(t, err)
		lines := plugin.rest()
		p.nextEnd()
		return lines
	}
	nothing := func(*launcherv1alpha1.StartPlugin) {}

	environment := []string{
		"HOME=/tmp", "LANG=C.UTF-8", "LOGNAME=agent", "PATH=/usr/local/bin:/usr/bin:/bin", "TMPDIR=/tmp", "USER=agent",
	}
	assert.Equal(t, environment, say(nothing, "environment"))
	withCA := say(func(s *launcherv1alpha1.StartPlugin) {
		s.Box.Secrets = []*corev1alpha1.Secret{{Name: "token", Hosts: s.GetBox().GetHosts(), Placeholder: "a-placeholder-of-some-length"}}
	}, "environment")
	assert.Contains(t, withCA, "SSL_CERT_FILE="+caPath)
	assert.Len(t, withCA, len(environment)+5)

	descriptors := say(nothing, "descriptors")
	require.Len(t, descriptors, 7)
	for i, want := range []string{"0 /dev/null", "1 ", "2 ", "3 socket", "4 socket", "5 /memfd", "6 pipe"} {
		assert.True(t, strings.HasPrefix(descriptors[i], want), "%s is not %s", descriptors[i], want)
	}

	assert.Equal(t, []string{" <nil>"}, say(nothing, "key"))
	assert.Equal(t, []string{"the-key <nil>"}, say(func(s *launcherv1alpha1.StartPlugin) { s.Key = "model" }, "key"))

	info, err := proto.Marshal(&pluginv1alpha1.StartInfo{Plugin: "hands", Endpoints: []*pluginv1alpha1.Endpoint{
		{Name: "node", Path: "/run/adam/sockets/node"}, {Name: "gateway", Path: gatewayPath},
	}})
	require.NoError(t, err)
	assert.Equal(t, []string{fmt.Sprintf("%q <nil>", info)}, say(func(s *launcherv1alpha1.StartPlugin) {
		s.Info = &pluginv1alpha1.StartInfo{Plugin: "hands"}
	}, "info"))
}

func TestRun_NothingOfOneStartIsLeftForTheNext(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	for range 2 {
		plugin, err := p.run(p.order("temporary"))
		require.NoError(t, err)
		assert.Equal(t, []string{"0 <nil>"}, plugin.rest())
		p.nextEnd()
	}
}

func TestRun_AStoppedPluginIsEndedWithItsChildren(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	order := p.order("stubborn")
	plugin, err := p.run(order)
	require.NoError(t, err)
	require.Equal(t, "ready", plugin.line())
	require.Len(t, p.service.Plugins(), 1)

	ended := p.service.EndPlugin(&launcherv1alpha1.EndPlugin{Plugin: "hands", Instance: order.GetInstance(), GraceMs: 300})

	assert.EqualValues(t, unix.SIGKILL, ended.GetEnd().GetSignal())
	// The child held the socket too.
	assert.Empty(t, plugin.rest())
	assert.Empty(t, p.service.Plugins())
	again := p.service.EndPlugin(&launcherv1alpha1.EndPlugin{Plugin: "hands", Instance: order.GetInstance()})
	assert.True(t, proto.Equal(ended, again), "the end is known afterwards")
	assert.Empty(t, p.ended, "who asked gets no event too")
}

func TestRun_WhatAPluginLeavesEndsWithIt(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	plugin, err := p.run(p.order("leave"))
	require.NoError(t, err)

	assert.Equal(t, []string{"<nil>"}, plugin.rest(), "its child has the socket too")
	assert.EqualValues(t, 7, p.nextEnd().GetEnd().GetExitStatus())
}

func TestRun_APluginOutlivesItsLauncher(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	order := p.order("wait")
	plugin, err := p.run(order)
	require.NoError(t, err)
	require.Equal(t, "ready", plugin.line())

	require.NoError(t, p.service.Close())
	p.startLauncher()
	require.Len(t, p.service.Plugins(), 1)
	assert.Equal(t, order.GetInstance(), p.service.Plugins()[0].GetInstance())
	_, err = p.run(p.order("wait"))
	require.ErrorContains(t, err, "still runs")

	// Its end comes while no launcher is there, and the next one hears of it.
	require.NoError(t, p.service.Close())
	require.NoError(t, plugin.conn.Close())
	time.Sleep(300 * time.Millisecond)
	p.startLauncher()
	ended := p.nextEnd()
	assert.Equal(t, order.GetInstance(), ended.GetInstance())
	assert.EqualValues(t, 7, ended.GetEnd().GetExitStatus())
}

func TestRun_APluginOfAContainerThatDiedIsLost(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	order := p.order("wait")
	plugin, err := p.run(order)
	require.NoError(t, err)
	require.Equal(t, "ready", plugin.line())

	require.NoError(t, p.container.Process.Kill())
	assert.Empty(t, plugin.rest())
	p.startContainer()

	ended := p.nextEnd()
	assert.Equal(t, order.GetInstance(), ended.GetInstance())
	assert.NotNil(t, ended.GetEnd().GetLost())
	plugin, err = p.run(p.order("wait"))
	require.NoError(t, err)
	assert.Equal(t, "ready", plugin.line())
}

func TestRun_NobodyTakesThePlaceOfTheWrapper(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	order := p.order("pretend")
	plugin, err := p.run(order)
	require.NoError(t, err)

	assert.True(t, strings.HasPrefix(plugin.line(), "closed "))
	assert.Len(t, p.service.Plugins(), 1)
	ended := p.service.EndPlugin(&launcherv1alpha1.EndPlugin{Plugin: "hands", Instance: order.GetInstance()})
	assert.EqualValues(t, unix.SIGKILL, ended.GetEnd().GetSignal())
}

func TestRun_AContainerThatIsToStopEndsItsPlugin(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	plugin, err := p.run(p.order("wait"))
	require.NoError(t, err)
	require.Equal(t, "ready", plugin.line())

	require.NoError(t, signalFirst(p.container.Process.Pid, unix.SIGTERM))
	// The core ends the plugin, and the wrapper goes with it.
	time.Sleep(200 * time.Millisecond)
	require.Len(t, p.service.Plugins(), 1, "the core gets its time")
	require.NoError(t, plugin.conn.Close())
	require.NoError(t, p.container.Wait())
}

// signalFirst signals the first process of the container that bubblewrap, the process pid, made.
func signalFirst(pid int, signal unix.Signal) error {
	children, err := os.ReadFile(fmt.Sprintf("/proc/%d/task/%d/children", pid, pid))
	if err != nil {
		return err
	}
	var child int
	if _, err := fmt.Sscan(string(children), &child); err != nil {
		return err
	}
	return unix.Kill(child, signal)
}

func TestRun_RefusesAStartThatItCannotKeepIn(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.flags = nil
	require.NoError(t, os.Symlink("work", filepath.Join(p.files, "other", "link")))
	p.start()
	folder := func(target string, writable bool) func(*launcherv1alpha1.StartPlugin) {
		return func(s *launcherv1alpha1.StartPlugin) {
			s.Box.Folders = []*corev1alpha1.Folder{{Target: target, Writable: writable}}
		}
	}
	tests := []struct {
		name   string
		change func(*launcherv1alpha1.StartPlugin)
		want   string
	}{
		{"another plugin", func(s *launcherv1alpha1.StartPlugin) { s.Plugin = "eyes" }, "no container for a plugin"},
		{"no gateway", func(s *launcherv1alpha1.StartPlugin) { s.Box.Hosts = []string{"example.com:443"} }, "--gateway"},
		{"no CA", func(s *launcherv1alpha1.StartPlugin) {
			s.Box.Secrets = []*corev1alpha1.Secret{{Name: "token", Hosts: []string{"example.com:443"}}}
		}, "--ca"},
		{"no key", func(s *launcherv1alpha1.StartPlugin) { s.Key = "model" }, "not given the key model"},
		{"a computer", func(s *launcherv1alpha1.StartPlugin) { s.CommandBox = &corev1alpha1.Box{} }, "no boxes of commands"},
		{"another digest", func(s *launcherv1alpha1.StartPlugin) { s.Program.Digest = make([]byte, 32) }, "another digest"},
		{"no program", func(s *launcherv1alpha1.StartPlugin) { s.Program = &corev1alpha1.Program{Path: "/srv/none"} }, "/srv/none"},
		{"a folder at /tmp", folder("/tmp", true), "something else at /tmp"},
		{"a folder over all", folder("/", false), "something else at"},
		{"a folder with the launcher's socket", folder("/run", false), "may not have"},
		{"a folder with its program", folder("/run/adam", true), "may not have"},
		{"no folder", folder("/srv/none", false), "/srv/none"},
		{"no socket", func(s *launcherv1alpha1.StartPlugin) { s.Box.Sockets = []*corev1alpha1.LocalSocket{{Name: "none"}} }, "none"},
	}
	for _, test := range tests {
		order := p.order("wait")
		order.Box.Hosts = nil
		test.change(order)
		_, err := p.run(order)
		require.ErrorContains(t, err, test.want, test.name)
	}
	order := p.order("wait")
	order.Box.Hosts = nil
	plugin, err := p.run(order)
	require.NoError(t, err, "none of them is what is refused here")
	assert.Equal(t, "ready", plugin.line())
}

func TestRun_StartsNothingWhereTheKernelCannotKeepPluginsApart(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	// To this container the kernel looks as one without Landlock.
	filter, err := box.Filter([]uint32{unix.AF_UNIX, unix.AF_INET, unix.AF_INET6, unix.AF_NETLINK}, []uint32{unix.SYS_LANDLOCK_CREATE_RULESET})
	require.NoError(t, err)
	p.extra = []*os.File{filterFile(t, filter)}
	p.options = []string{"--seccomp", "3"}
	p.start()

	_, err = p.run(p.order("wait"))
	require.ErrorContains(t, err, "Linux 6.12")
}

func filterFile(t *testing.T, filter []unix.SockFilter) *os.File {
	t.Helper()
	f, err := os.CreateTemp(t.TempDir(), "filter")
	require.NoError(t, err)
	t.Cleanup(func() { _ = f.Close() })
	require.NoError(t, binary.Write(f, binary.NativeEndian, filter))
	_, err = f.Seek(0, 0)
	require.NoError(t, err)
	return f
}
