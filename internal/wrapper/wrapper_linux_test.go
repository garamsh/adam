package wrapper_test

import (
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/launcher/box"
	"github.com/garamsh/adam/internal/launcher/cluster"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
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
	"a pair of IPv4: no", "clone into a namespace: no", "clone3: no", "unshare: no", "setns: no",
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
		if line != "writing in a folder to read: no" {
			assert.Contains(t, line, ": yes", "without the wrapper")
		}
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
	work := filepath.Join(p.files, "work")
	require.NoError(t, os.Chmod(work, 0o750))
	require.NoError(t, os.WriteFile(filepath.Join(work, "kept"), nil, 0o600))
	p.start()
	for range 2 {
		plugin, err := p.run(p.order("temporary"))
		require.NoError(t, err)
		assert.Equal(t, []string{"0 <nil>"}, plugin.rest())
		p.nextEnd()
	}
	info, err := os.Stat(work)
	require.NoError(t, err)
	assert.Equal(t, os.FileMode(0o750), info.Mode().Perm(), "a link out of /tmp was followed")
	assert.FileExists(t, filepath.Join(work, "kept"))
}

func TestRun_EmptiesNothingThatIsMountedInTmp(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.options = []string{"--bind", filepath.Join(p.files, "other"), "/tmp/a/cache"}
	p.start()

	_, err := p.run(p.order("wait"))
	require.ErrorContains(t, err, "/tmp/a/cache")
	content, err := os.ReadFile(filepath.Join(p.files, "other", "file"))
	require.NoError(t, err)
	assert.Equal(t, "other", string(content))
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
	stale, err := os.ReadFile(filepath.Join(p.wrappers, "hands", cluster.TokenName))
	require.NoError(t, err)
	order := p.order("pretend", "not-"+string(stale))
	plugin, err := p.run(order)
	require.NoError(t, err)
	for _, want := range []string{"token: false", "mode: false", "answered: false"} {
		require.Equal(t, want, plugin.line())
	}

	// The wrapper and its plugin race for the next launcher.
	require.NoError(t, p.service.Close())
	time.Sleep(300 * time.Millisecond)
	p.startLauncher()
	require.Len(t, p.service.Plugins(), 1)
	ended := p.service.EndPlugin(&launcherv1alpha1.EndPlugin{Plugin: "hands", Instance: order.GetInstance()})
	assert.EqualValues(t, unix.SIGKILL, ended.GetEnd().GetSignal())
	assert.Empty(t, plugin.rest(), "it was said to have ended, and did not")
	plugin, err = p.run(p.order("wait"))
	require.NoError(t, err)
	assert.Equal(t, "ready", plugin.line())
}

func TestNewService_AnswersNobodyWithTheTokenOfAnEarlierStart(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	folder := filepath.Join(p.wrappers, "hands")
	answered := func(token string) bool {
		conn, err := net.Dial("unix", filepath.Join(folder, cluster.SocketName))
		require.NoError(t, err)
		defer conn.Close()
		require.NoError(t, conn.SetReadDeadline(time.Now().Add(patience)))
		require.NoError(t, frame.Write(conn, &launcherv1alpha1.WrapperToLauncher{Message: &launcherv1alpha1.WrapperToLauncher_Hello{
			Hello: &launcherv1alpha1.WrapperHello{Plugin: "hands", Token: token},
		}}))
		answer := &launcherv1alpha1.LauncherToWrapper{}
		return frame.Read(conn, answer) == nil && answer.GetWelcome() != nil
	}
	token := func() string {
		content, err := os.ReadFile(filepath.Join(folder, cluster.TokenName))
		require.NoError(t, err)
		return string(content)
	}
	p.startLauncher()
	first := token()
	assert.False(t, answered(""))
	// Who says nothing makes room for others long before its time is over.
	silent, err := net.Dial("unix", filepath.Join(folder, cluster.SocketName))
	require.NoError(t, err)
	defer silent.Close()
	for range 128 {
		conn, err := net.Dial("unix", filepath.Join(folder, cluster.SocketName))
		require.NoError(t, err)
		defer conn.Close()
	}
	require.NoError(t, silent.SetReadDeadline(time.Now().Add(5*time.Second)))
	_, err = silent.Read(make([]byte, 1))
	require.ErrorIs(t, err, io.EOF)
	assert.True(t, answered(first))
	began := time.Now()
	require.NoError(t, p.service.Close())
	assert.Less(t, time.Since(began), 5*time.Second, "it waited for who says nothing")

	p.startLauncher()
	assert.False(t, answered(first))
	assert.True(t, answered(token()))
}

func TestNewService_TakesLittleFromWhoDidNotSayTheToken(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.startLauncher()
	folder := filepath.Join(p.wrappers, "hands")
	dial := func() net.Conn {
		conn, err := net.Dial("unix", filepath.Join(folder, cluster.SocketName))
		require.NoError(t, err)
		t.Cleanup(func() { _ = conn.Close() })
		return conn
	}
	// closes says whether the launcher closes a connection long before the time for the token is over.
	closes := func(conn net.Conn, within time.Duration) bool {
		require.NoError(t, conn.SetReadDeadline(time.Now().Add(within)))
		_, err := conn.Read(make([]byte, 1))
		return !errors.Is(err, os.ErrDeadlineExceeded)
	}
	names := func(size uint32) net.Conn {
		conn := dial()
		_, err := conn.Write(binary.BigEndian.AppendUint32(nil, size))
		require.NoError(t, err)
		return conn
	}
	var before, after runtime.MemStats
	runtime.ReadMemStats(&before)
	for range 128 {
		require.True(t, closes(names(frame.MaxSize), 5*time.Second), "it waits for a message of 16 MiB")
	}
	runtime.ReadMemStats(&after)
	assert.Less(t, after.TotalAlloc-before.TotalAlloc, uint64(512<<20), "the lengths took memory")
	assert.True(t, closes(names(4<<10+1), 5*time.Second))
	assert.False(t, closes(names(4<<10), time.Second), "a message of that length may still come")

	// Who said it may send as much as anybody.
	conn := dial()
	token, err := os.ReadFile(filepath.Join(folder, cluster.TokenName))
	require.NoError(t, err)
	require.NoError(t, frame.Write(conn, &launcherv1alpha1.WrapperToLauncher{Message: &launcherv1alpha1.WrapperToLauncher_Hello{
		Hello: &launcherv1alpha1.WrapperHello{Plugin: "hands", Token: string(token)},
	}}))
	require.NoError(t, conn.SetReadDeadline(time.Now().Add(patience)))
	require.NoError(t, frame.Read(conn, &launcherv1alpha1.LauncherToWrapper{}))
	require.NoError(t, frame.Write(conn, &launcherv1alpha1.WrapperToLauncher{Message: &launcherv1alpha1.WrapperToLauncher_PluginNotStarted{
		PluginNotStarted: &launcherv1alpha1.PluginNotStarted{Plugin: "hands", Instance: "none", Reason: strings.Repeat("x", 64<<10)},
	}}))
	assert.False(t, closes(conn, time.Second))
}

func TestRun_EndsWhatNoLauncherCanEnd(t *testing.T) {
	t.Parallel()
	// Each is what the wrapper finds in place of a launcher that answers.
	listen := func(t *testing.T, p *pod, serve func(net.Conn)) string {
		path := filepath.Join(p.wrappers, "hands", cluster.SocketName)
		listener, err := net.Listen("unix", path)
		require.NoError(t, err)
		t.Cleanup(func() { _ = listener.Close() })
		go func() {
			// A connection that nothing holds is closed by the runtime.
			var open []net.Conn
			defer func() {
				for _, conn := range open {
					_ = conn.Close()
				}
			}()
			for {
				conn, err := listener.Accept()
				if err != nil {
					return
				}
				open = append(open, conn)
				serve(conn)
			}
		}()
		return path
	}
	silent := func(net.Conn) {}
	for name, block := range map[string]func(*testing.T, *pod){
		"a socket that it may not open": func(t *testing.T, p *pod) { require.NoError(t, os.Chmod(listen(t, p, silent), 0)) },
		"a token that it may not read": func(t *testing.T, p *pod) {
			listen(t, p, silent)
			require.NoError(t, os.Chmod(filepath.Join(p.wrappers, "hands", cluster.TokenName), 0))
		},
		"who listens says nothing":   func(t *testing.T, p *pod) { listen(t, p, silent) },
		"who listens closes at once": func(t *testing.T, p *pod) { listen(t, p, func(conn net.Conn) { _ = conn.Close() }) },
		"who listens closes a bit later": func(t *testing.T, p *pod) {
			listen(t, p, func(conn net.Conn) { time.AfterFunc(1500*time.Millisecond, func() { _ = conn.Close() }) })
		},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			p := newPod(t)
			p.flags = append(p.flags, "--shut-out", "1s")
			p.start()
			plugin, err := p.run(p.order("wait"))
			require.NoError(t, err)
			require.Equal(t, "ready", plugin.line())

			require.NoError(t, p.service.Close())
			block(t, p)

			assert.Empty(t, plugin.rest())
			require.Error(t, p.wait())
			assert.Contains(t, p.said.String(), "does not answer")
		})
	}
	for name, leave := range map[string]func(*testing.T, *pod){
		"no launcher": func(*testing.T, *pod) {},
		"a launcher that was killed": func(t *testing.T, p *pod) {
			path := filepath.Join(p.wrappers, "hands", cluster.SocketName)
			listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: path, Net: "unix"})
			require.NoError(t, err)
			listener.SetUnlinkOnClose(false)
			require.NoError(t, listener.Close())
			require.FileExists(t, path)
		},
	} {
		t.Run(name+" is waited for", func(t *testing.T) {
			t.Parallel()
			p := newPod(t)
			p.flags = append(p.flags, "--shut-out", "1s")
			p.start()
			order := p.order("wait")
			plugin, err := p.run(order)
			require.NoError(t, err)
			require.Equal(t, "ready", plugin.line())

			require.NoError(t, p.service.Close())
			leave(t, p)
			time.Sleep(3 * time.Second)

			p.startLauncher()
			require.Len(t, p.service.Plugins(), 1)
			assert.Equal(t, order.GetInstance(), p.service.Plugins()[0].GetInstance())
		})
	}
}

func TestRun_WaitsInLineWhereOthersTakeTheLaunchersRoom(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.flags = append(p.flags, "--shut-out", "1s")
	p.start()
	plugin, err := p.run(p.order("wait"))
	require.NoError(t, err)
	require.Equal(t, "ready", plugin.line())
	require.NoError(t, p.service.Close())

	// One that has no room for a connection more, as others came first.
	path := filepath.Join(p.wrappers, "hands", cluster.SocketName)
	listener, err := unix.Socket(unix.AF_UNIX, unix.SOCK_STREAM|unix.SOCK_CLOEXEC|unix.SOCK_NONBLOCK, 0)
	require.NoError(t, err)
	defer unix.Close(listener)
	full := filepath.Join(p.wrappers, "hands", "full")
	require.NoError(t, unix.Bind(listener, &unix.SockaddrUnix{Name: full}))
	require.NoError(t, unix.Listen(listener, 1))
	for {
		conn, err := net.Dial("unix", full)
		if err != nil {
			require.ErrorIs(t, err, unix.EAGAIN)
			break
		}
		defer conn.Close()
	}
	require.NoError(t, os.Rename(full, path))
	// Who tried again and again would have given up by now.
	time.Sleep(2500 * time.Millisecond)

	require.Eventually(t, func() bool {
		number, _, err := unix.Accept(listener)
		if err != nil {
			return false
		}
		f := os.NewFile(uintptr(number), "taken")
		defer f.Close()
		conn, err := net.FileConn(f)
		require.NoError(t, err)
		defer conn.Close()
		require.NoError(t, conn.SetReadDeadline(time.Now().Add(200*time.Millisecond)))
		m := &launcherv1alpha1.WrapperToLauncher{}
		return frame.Read(conn, m) == nil && m.GetHello().GetPlugin() == "hands"
	}, 4*time.Second, 10*time.Millisecond, "the wrapper is not in the line")
}

func TestRun_KeepsItsMemoryAndGivesNoRights(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.options = []string{"--cap-add", "CAP_NET_BIND_SERVICE"}
	says := func(answer bool) []string {
		var out []string
		for _, what := range []string{"the first process is open to its user", "CapPrm has rights", "CapEff has rights", "CapAmb has rights"} {
			out = append(out, fmt.Sprintf("%s: %t <nil>", what, answer))
		}
		return out
	}
	bare := p.command("probe", "guarded")
	bare.Env = append(os.Environ(), "PROBE_OUTPUT=1")
	bare.Stdout = nil
	out, _ := bare.Output()
	require.Equal(t, says(true), strings.Split(strings.TrimSpace(string(out)), "\n"), "without the wrapper")

	p.start()
	plugin, err := p.run(p.order("guarded"))
	require.NoError(t, err)
	assert.Equal(t, says(false), plugin.rest())
}

func TestRun_LimitsTheProcessesOfAPlugin(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.start()
	plugin, err := p.run(p.order("limit"))
	require.NoError(t, err)
	assert.Equal(t, []string{"at most 4096, and never more than 4096 <nil>", "raised: false"}, plugin.rest())
}

func TestRun_CountsTheProcessesOfItsPodAlone(t *testing.T) {
	t.Parallel()
	// Both run as one user, each in a user namespace of its own.
	crowded, p := newPod(t), newPod(t)
	crowded.start()
	plugin, err := crowded.run(crowded.order("share", "@"+crowded.wrappers))
	require.NoError(t, err)
	require.Equal(t, "ready", plugin.line())
	p.start()
	plugin, err = p.run(p.order("room"))
	require.NoError(t, err)
	assert.Equal(t, []string{"<nil>"}, plugin.rest())
}

func TestRun_IsNotForRoot(t *testing.T) {
	t.Parallel()
	p := newPod(t)
	p.options = []string{"--uid", "0"}
	p.startContainer()

	require.Error(t, p.wait())
	assert.Contains(t, p.said.String(), "as root")
}

func TestRun_RefusesAContainerThatHoldsMoreThanTheSpecGives(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		change func(*testing.T, *pod, *launcherv1alpha1.StartPlugin)
		want   string
	}{
		"a folder to read, mounted for writing": {func(_ *testing.T, p *pod, _ *launcherv1alpha1.StartPlugin) {
			p.options = []string{"--bind", filepath.Join(p.files, "read"), readPath}
		}, readPath + " is to be read only"},
		"a mount for writing in a folder to read": {func(t *testing.T, p *pod, _ *launcherv1alpha1.StartPlugin) {
			require.NoError(t, os.Mkdir(filepath.Join(p.files, "read", "a part"), 0o700))
			p.options = []string{"--bind", filepath.Join(p.files, "other"), readPath + "/a part"}
		}, readPath + "/a part is to be read only"},
		"the launcher's folder, mounted for writing": {func(_ *testing.T, p *pod, _ *launcherv1alpha1.StartPlugin) {
			p.options = []string{"--bind", filepath.Join(p.wrappers, "hands"), launcherAt}
		}, launcherAt + " is to be read only"},
		"a gateway without hosts": {func(_ *testing.T, _ *pod, s *launcherv1alpha1.StartPlugin) {
			s.Box.Hosts = nil
		}, "names no host"},
		"a socket that is not named": {func(_ *testing.T, _ *pod, s *launcherv1alpha1.StartPlugin) {
			s.Box.Sockets = nil
		}, "does not name the socket node"},
		"a socket below, that is not named": {func(t *testing.T, p *pod, _ *launcherv1alpha1.StartPlugin) {
			require.NoError(t, os.Mkdir(filepath.Join(p.files, "sockets", "part"), 0o700))
			listener, err := net.Listen("unix", filepath.Join(p.files, "sockets", "part", "node"))
			require.NoError(t, err)
			t.Cleanup(func() { _ = listener.Close() })
		}, "does not name the socket part/node"},
		"a folder that nobody named": {func(_ *testing.T, p *pod, _ *launcherv1alpha1.StartPlugin) {
			p.options = []string{"--ro-bind", filepath.Join(p.files, "other"), "/srv/other"}
		}, "not told of: /srv/other"},
		"a socket that nobody named": {func(_ *testing.T, p *pod, _ *launcherv1alpha1.StartPlugin) {
			p.options = []string{"--ro-bind", filepath.Join(p.files, "sockets", "node"), "/srv/node"}
		}, "not told of: /srv/node"},
		"a folder in the image": {func(_ *testing.T, p *pod, _ *launcherv1alpha1.StartPlugin) {
			p.options = []string{"--tmpfs", "/etc", "--ro-bind", filepath.Join(p.files, "other"), "/etc/other"}
		}, "not told of: /etc/other"},
		"a folder over one of its own": {func(_ *testing.T, p *pod, s *launcherv1alpha1.StartPlugin) {
			p.options = []string{"--tmpfs", "/srv", "--bind", filepath.Join(p.files, "work"), workPath, "--ro-bind", filepath.Join(p.files, "read"), readPath}
		}, "not told of: /srv"},
		"a folder beside the key": {func(_ *testing.T, p *pod, _ *launcherv1alpha1.StartPlugin) {
			p.options = []string{"--ro-bind", filepath.Join(p.files, "other"), filepath.Dir(filepath.Dir(keyPath)) + "/other"}
		}, "not told of: /run/adam/other"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			p := newPod(t)
			order := p.order("wait")
			test.change(t, p, order)
			p.start()
			_, err := p.run(order)
			require.ErrorContains(t, err, test.want)
		})
	}

	// What is mounted for writing in a folder to read is the spec's when the spec says so, a file that is no
	// socket is no way out, and a cluster mounts the token of an account.
	p := newPod(t)
	require.NoError(t, os.WriteFile(filepath.Join(p.files, "sockets", "node.lock"), nil, 0o600))
	require.NoError(t, os.Symlink("nowhere", filepath.Join(p.files, "sockets", "link")))
	require.NoError(t, os.Mkdir(filepath.Join(p.files, "read", "part"), 0o700))
	p.options = []string{
		"--bind", filepath.Join(p.files, "other"), readPath + "/part",
		"--ro-bind", filepath.Join(p.files, "other"), "/run/secrets/kubernetes.io/serviceaccount",
	}
	p.start()
	order := p.order("wait")
	order.Box.Folders = append(order.Box.Folders, &corev1alpha1.Folder{Target: readPath + "/part", Writable: true})
	plugin, err := p.run(order)
	require.NoError(t, err)
	assert.Equal(t, "ready", plugin.line())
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
	require.NoError(t, p.wait())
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
