package launcher_test

import (
	"bufio"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/types/known/durationpb"

	"github.com/garamsh/adam/internal/launcher"
	"github.com/garamsh/adam/internal/launcher/box"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

const patience = 30 * time.Second

// TestMain lets the test binary be the supervisor of a box and a plugin.
func TestMain(m *testing.M) {
	if len(os.Args) > 1 {
		switch os.Args[1] {
		case box.Verb:
			os.Exit(box.Supervise())
		case "plugin":
			os.Exit(plugin())
		}
	}
	os.Exit(m.Run())
}

// task is what a test has a plugin do.
type task struct {
	// Shell is a script, or, when empty, Dial is a network and an address.
	Shell string
	Dial  []string
	// ReadFD is a descriptor to read to its end.
	ReadFD int
	// Inherited asks for the descriptors that the plugin was started with.
	Inherited bool
}

// plugin is a program that does what comes over its main socket.
func plugin() int {
	conn := os.NewFile(3, "main")
	lines := bufio.NewScanner(conn)
	for lines.Scan() {
		var do task
		if err := json.Unmarshal(lines.Bytes(), &do); err != nil {
			return 1
		}
		var out []byte
		switch {
		case do.Shell != "":
			// Not closed on exec, so that the shell sees what the plugin has.
			out, _ = exec.Command("bash", "-c", do.Shell).CombinedOutput()
		case do.Dial != nil:
			if c, err := net.DialTimeout(do.Dial[0], do.Dial[1], 2*time.Second); err != nil {
				out = []byte("refused")
			} else {
				_ = c.Close()
				out = []byte("connected")
			}
		case do.Inherited:
			out = inherited()
		case do.ReadFD != 0:
			var err error
			if out, err = io.ReadAll(os.NewFile(uintptr(do.ReadFD), "read")); err != nil {
				out = []byte("error: " + err.Error())
			}
		}
		answer, _ := json.Marshal(string(out))
		if _, err := conn.Write(append(answer, '\n')); err != nil {
			return 1
		}
	}
	return 0
}

// inherited are the descriptors that came over the exec. Go closes on exec all that it opens itself, and no
// descriptor with that mark comes over one.
func inherited() []byte {
	entries, err := os.ReadDir("/proc/self/fd")
	if err != nil {
		return []byte(err.Error())
	}
	var numbers []int
	for _, entry := range entries {
		fd, err := strconv.Atoi(entry.Name())
		if err != nil {
			return []byte(err.Error())
		}
		// The folder that was just read is gone.
		if flags, err := unix.FcntlInt(uintptr(fd), unix.F_GETFD, 0); err == nil && flags&unix.FD_CLOEXEC == 0 {
			numbers = append(numbers, fd)
		}
	}
	slices.Sort(numbers)
	return []byte(strings.Trim(fmt.Sprint(numbers), "[]"))
}

// itself is the test binary as a plugin's program.
var itself = sync.OnceValue(func() *corev1alpha1.Program {
	path, err := os.Executable()
	if err != nil {
		panic(err)
	}
	b, err := os.ReadFile(path)
	if err != nil {
		panic(err)
	}
	digest := sha256.Sum256(b)
	return &corev1alpha1.Program{Path: path, Arguments: []string{"plugin"}, Digest: digest[:]}
})

// events are those that a launcher told.
type events struct {
	plugins chan *launcherv1alpha1.PluginEnded
	boxes   chan *launcherv1alpha1.BoxState
}

func (e events) PluginEnded(ended *launcherv1alpha1.PluginEnded) { e.plugins <- ended }
func (e events) BoxChanged(state *launcherv1alpha1.BoxState)     { e.boxes <- state }

// body is a launcher with a folder.
type body struct {
	launcher.Service
	events
	t      *testing.T
	folder string
	// work is a folder of the person's that command boxes have at /work.
	work   string
	config launcher.Config
	starts int
	closed bool
}

func newMaker(t testing.TB, tools box.Tools) *box.Maker {
	t.Helper()
	m, err := box.NewMaker(tools, slog.Default())
	require.NoError(t, err)
	t.Cleanup(func() { _ = m.Close() })
	return m
}

// folderOfBody makes the folder of a body beside those of others.
func folderOfBody(t testing.TB, bodies, name string) string {
	t.Helper()
	folder := filepath.Join(bodies, name)
	require.NoError(t, os.MkdirAll(folder, 0o700))
	return folder
}

func newBody(t *testing.T, change ...func(*launcher.Config)) *body {
	t.Helper()
	return bodyIn(t, folderOfBody(t, filepath.Join(shortFolder(t), "bodies"), "one"), change...)
}

func bodyIn(t *testing.T, folder string, change ...func(*launcher.Config)) *body {
	t.Helper()
	b := &body{t: t, folder: folder, work: t.TempDir(), config: launcher.Config{Folder: folder, Maker: newMaker(t, box.Tools{}), Log: slog.Default()}}
	for _, c := range change {
		c(&b.config)
	}
	b.open()
	t.Cleanup(func() {
		if b.closed {
			b.open()
		}
		for _, p := range b.Plugins() {
			b.EndPlugin(&launcherv1alpha1.EndPlugin{Plugin: p.GetPlugin(), Instance: p.GetInstance()})
		}
		boxes, _ := b.Boxes()
		for _, state := range boxes {
			_, _ = b.SignalBox(&launcherv1alpha1.SignalBox{Name: state.GetName(), Signal: 9})
			b.await(state.GetName())
		}
		b.shut()
	})
	return b
}

func (b *body) open() {
	b.t.Helper()
	service, err := launcher.NewService(context.WithoutCancel(b.t.Context()), b.config)
	require.NoError(b.t, err)
	b.Service, b.closed = service, false
	b.events = events{plugins: make(chan *launcherv1alpha1.PluginEnded, 64), boxes: make(chan *launcherv1alpha1.BoxState, 1024)}
	b.Tell(b.events)
}

func (b *body) shut() {
	b.t.Helper()
	require.NoError(b.t, b.Close())
	b.closed = true
}

// running is a plugin that a test talks to.
type running struct {
	t        *testing.T
	name     string
	instance string
	main     *os.File
	halt     *os.File
	lines    *bufio.Reader
}

func pair(t testing.TB) (ours, theirs *os.File) {
	t.Helper()
	fds, err := unix.Socketpair(unix.AF_UNIX, unix.SOCK_STREAM|unix.SOCK_CLOEXEC, 0)
	require.NoError(t, err)
	return os.NewFile(uintptr(fds[0]), "ours"), os.NewFile(uintptr(fds[1]), "theirs")
}

func (b *body) request(name string, change ...func(*launcherv1alpha1.StartPlugin)) *launcherv1alpha1.StartPlugin {
	b.starts++
	start := &launcherv1alpha1.StartPlugin{
		Plugin: name, Instance: fmt.Sprintf("start-%d-%s", b.starts, rand.Text()[:6]), Program: itself(),
		Info: &pluginv1alpha1.StartInfo{}, Box: &corev1alpha1.Box{},
	}
	for _, c := range change {
		c(start)
	}
	return start
}

func (b *body) try(name string, change ...func(*launcherv1alpha1.StartPlugin)) (*running, error) {
	b.t.Helper()
	start := b.request(name, change...)
	main, theirMain := pair(b.t)
	halt, theirHalt := pair(b.t)
	defer theirMain.Close()
	defer theirHalt.Close()
	b.t.Cleanup(func() { _, _ = main.Close(), halt.Close() })
	if err := b.StartPlugin(b.t.Context(), start, []*os.File{theirMain, theirHalt}); err != nil {
		return nil, err
	}
	return &running{t: b.t, name: name, instance: start.GetInstance(), main: main, halt: halt, lines: bufio.NewReader(main)}, nil
}

func (b *body) plugin(name string, change ...func(*launcherv1alpha1.StartPlugin)) *running {
	b.t.Helper()
	p, err := b.try(name, change...)
	require.NoError(b.t, err)
	return p
}

// hands is the plugin that may open boxes, with the test's own folder at /work.
func (b *body) hands(change ...func(*corev1alpha1.Box)) *running {
	b.t.Helper()
	return b.plugin("hands", b.commands(change...))
}

func (b *body) commands(change ...func(*corev1alpha1.Box)) func(*launcherv1alpha1.StartPlugin) {
	rules := &corev1alpha1.Box{Folders: []*corev1alpha1.Folder{{Source: b.work, Target: "/work", Writable: true}}}
	for _, c := range change {
		c(rules)
	}
	return func(s *launcherv1alpha1.StartPlugin) { s.CommandBox = rules }
}

func (p *running) do(do task) string {
	p.t.Helper()
	line, err := json.Marshal(do)
	require.NoError(p.t, err)
	_, err = p.main.Write(append(line, '\n'))
	require.NoError(p.t, err)
	answer, err := p.lines.ReadBytes('\n')
	require.NoError(p.t, err)
	var out string
	require.NoError(p.t, json.Unmarshal(answer, &out))
	return out
}

func (p *running) shell(script string) string {
	p.t.Helper()
	return p.do(task{Shell: script})
}

func (b *body) end(p *running, grace time.Duration) *launcherv1alpha1.PluginEnded {
	b.t.Helper()
	return b.EndPlugin(&launcherv1alpha1.EndPlugin{Plugin: p.name, Instance: p.instance, GraceMs: uint32(grace.Milliseconds())})
}

func named(key string, sending uint32) *launcherv1alpha1.BoxName {
	return &launcherv1alpha1.BoxName{RepeatKey: key, Sending: sending}
}

func opening(name *launcherv1alpha1.BoxName, script string) *launcherv1alpha1.OpenBox {
	return &launcherv1alpha1.OpenBox{
		Name: name, Command: []string{"bash", "-c", script}, MaxOutputBytes: 1 << 20, StartWithin: durationpb.New(time.Minute),
	}
}

// await returns the last state of a box.
func (b *body) await(name *launcherv1alpha1.BoxName) *launcherv1alpha1.BoxState {
	b.t.Helper()
	var last *launcherv1alpha1.BoxState
	require.Eventually(b.t, func() bool {
		boxes, err := b.Boxes()
		require.NoError(b.t, err)
		for _, state := range boxes {
			if state.GetName().GetRepeatKey() == name.GetRepeatKey() && state.GetName().GetSending() == name.GetSending() {
				last = state
			}
		}
		return last.GetEnded() != nil || last.GetNotStarted() != nil
	}, patience, 10*time.Millisecond, "the box %s", name.GetRepeatKey())
	return last
}

// awaitRunning returns when a command runs. It only looks, since asking about a box settles it.
func (b *body) awaitRunning(name *launcherv1alpha1.BoxName) {
	b.t.Helper()
	require.Eventually(b.t, func() bool {
		boxes, err := b.Boxes()
		require.NoError(b.t, err)
		return slices.ContainsFunc(boxes, func(s *launcherv1alpha1.BoxState) bool {
			return s.GetName().GetRepeatKey() == name.GetRepeatKey() && s.GetRunning() != nil
		})
	}, patience, 10*time.Millisecond)
}

// command runs a script in a box and returns what it printed.
func (b *body) command(script string, change ...func(*launcherv1alpha1.OpenBox)) string {
	b.t.Helper()
	b.starts++
	open := opening(named("command-"+strconv.Itoa(b.starts)+"-"+strings.ToLower(rand.Text()[:6]), 1), script)
	for _, c := range change {
		c(open)
	}
	_, err := b.OpenBox(open)
	require.NoError(b.t, err)
	state := b.await(open.GetName())
	require.NotNil(b.t, state.GetEnded(), "%v", state)
	require.Nil(b.t, state.GetEnded().GetLost(), "%v", state)
	return b.output(open.GetName())
}

func (b *body) output(name *launcherv1alpha1.BoxName) string {
	b.t.Helper()
	out, err := os.ReadFile(filepath.Join(b.folder, "launcher", "outputs", fmt.Sprintf("%s.%d.log", name.GetRepeatKey(), name.GetSending())))
	require.NoError(b.t, err)
	return string(out)
}

func digestOf(path string) []byte {
	b, err := os.ReadFile(path)
	if err != nil {
		panic(err)
	}
	digest := sha256.Sum256(b)
	return digest[:]
}

// shortFolder is like t.TempDir with a path that leaves room for the name of a socket.
func shortFolder(t testing.TB) string {
	t.Helper()
	folder, err := os.MkdirTemp("", "")
	require.NoError(t, err)
	t.Cleanup(func() { _ = os.RemoveAll(folder) })
	return folder
}

// gateway is a sluice that answers each connection with the box whose door it is.
type gateway struct {
	folder string
	mu     sync.Mutex
	doors  []launcher.Door
	open   map[string]net.Listener
	// ca is what it signs with.
	ca []byte
	// program is where it is, though none runs.
	program string
}

func newGateway(t testing.TB) *gateway {
	g := &gateway{program: "/usr/bin/env", folder: shortFolder(t), open: map[string]net.Listener{}, ca: []byte("-----BEGIN CERTIFICATE-----\nthe CA of this body\n-----END CERTIFICATE-----\n")}
	t.Cleanup(func() {
		g.mu.Lock()
		defer g.mu.Unlock()
		for _, l := range g.open {
			_ = l.Close()
		}
	})
	return g
}

func (g *gateway) Serve(_ context.Context, doors []launcher.Door) (map[string]launcher.Opening, error) {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.doors = slices.Clone(doors)
	out := map[string]launcher.Opening{}
	for _, door := range doors {
		folder := filepath.Join(g.folder, door.Box)
		if g.open[door.Box] == nil {
			if err := os.MkdirAll(folder, 0o700); err != nil {
				return nil, err
			}
			l, err := net.Listen("unix", filepath.Join(folder, "s"))
			if err != nil {
				return nil, err
			}
			g.open[door.Box] = l
			go func() {
				for {
					c, err := l.Accept()
					if err != nil {
						return
					}
					_, _ = c.Write([]byte("the door of " + door.Box))
					_ = c.Close()
				}
			}()
		}
		opening := launcher.Opening{Folder: folder, Socket: "s"}
		if len(door.Secrets) > 0 {
			opening.CA = g.ca
		}
		out[door.Box] = opening
	}
	for name, l := range g.open {
		if _, ok := out[name]; !ok {
			_ = l.Close()
			delete(g.open, name)
		}
	}
	return out, nil
}

func (g *gateway) Program() string { return g.program }

func (g *gateway) table() []launcher.Door {
	g.mu.Lock()
	defer g.mu.Unlock()
	return slices.Clone(g.doors)
}

// writeProgram writes a file that is run next. No other process is started meanwhile: it would hold the
// file open for writing for a moment, and Linux runs no such file.
func writeProgram(path string, content []byte) error {
	syscall.ForkLock.RLock()
	defer syscall.ForkLock.RUnlock()
	return os.WriteFile(path, content, 0o700)
}
