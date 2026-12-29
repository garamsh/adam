package socket

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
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

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/durationpb"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
)

// These tests run the program adam-launcher with the points at which it stops, and are its core and its
// connection.

const patience = 30 * time.Second

var binary = sync.OnceValues(func() (string, error) {
	path := filepath.Join(folderOfTests, "adam-launcher")
	out, err := exec.Command("go", "build", "-tags", "stoppoints", "-o", path, "github.com/garamsh/adam/cmd/adam-launcher").CombinedOutput()
	if err != nil {
		return "", fmt.Errorf("%w: %s", err, out)
	}
	return path, nil
})

var folderOfTests string

func TestMain(m *testing.M) {
	if len(os.Args) == 3 && os.Args[1] == "core" {
		// A core that only is there.
		conn, err := net.Dial("unix", os.Args[2])
		if err != nil {
			os.Exit(1)
		}
		_, _ = io.Copy(io.Discard, conn)
		os.Exit(0)
	}
	var err error
	if folderOfTests, err = os.MkdirTemp("", ""); err != nil {
		panic(err)
	}
	code := m.Run()
	_ = os.RemoveAll(folderOfTests)
	os.Exit(code)
}

// writeProgram writes a file that is run next. No other process is started meanwhile: it would hold the
// file open for writing for a moment, and Linux runs no such file.
func writeProgram(path string, content []byte) error {
	syscall.ForkLock.RLock()
	defer syscall.ForkLock.RUnlock()
	return os.WriteFile(path, content, 0o700)
}

// body is the folder of a body and the launcher that runs for it.
type body struct {
	t            *testing.T
	folder, work string
	// environment is added to that of the launcher.
	environment []string
	keys        map[string]string
	// program is another place of the launcher's program.
	program  string
	launcher *exec.Cmd
	log      string
	// watched is what the launcher gets by --parent-fd, and unnamed what it gets without a word.
	watched, unnamed *os.File
}

func newBody(t *testing.T) *body {
	t.Helper()
	top, err := os.MkdirTemp(folderOfTests, "")
	require.NoError(t, err)
	return bodyAt(t, top, "one")
}

// bodyAt is a body of this name on the machine whose bodies are below top.
func bodyAt(t *testing.T, top, name string) *body {
	t.Helper()
	b := &body{t: t, folder: filepath.Join(top, "bodies", name), work: t.TempDir(), log: filepath.Join(top, name+".log")}
	require.NoError(t, os.MkdirAll(b.folder, 0o700))
	t.Cleanup(func() {
		_ = os.RemoveAll(filepath.Join(b.folder, "stop"))
		b.kill()
		b.start()
		core := b.core()
		list := core.ask(&launcherv1alpha1.CoreToLauncher{Request: &launcherv1alpha1.CoreToLauncher_List{List: &launcherv1alpha1.List{}}}).GetListing()
		boxes := b.boxes()
		for _, state := range boxes.list() {
			_ = os.Remove(filepath.Join(b.record(state.GetName()), "stop-at"))
			boxes.ask(&launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_SignalBox{SignalBox: &launcherv1alpha1.SignalBox{Name: state.GetName(), Signal: 9}}})
			boxes.await(state.GetName())
		}
		for _, p := range list.GetPlugins() {
			core.end(p.GetPlugin(), p.GetInstance())
		}
		b.kill()
	})
	return b
}

func (b *body) start() {
	b.t.Helper()
	path, err := binary()
	require.NoError(b.t, err)
	if b.program != "" {
		path = b.program
	}
	log, err := os.OpenFile(b.log, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	require.NoError(b.t, err)
	defer log.Close()
	b.launcher = exec.Command(path, "--dir", b.folder)
	b.launcher.Stderr = log
	// Without the way to the user's manager, so that the test, which is the core, stays where it is.
	b.launcher.Env = append([]string{"PATH=" + os.Getenv("PATH")}, b.environment...)
	for name, value := range b.keys {
		from, to, err := os.Pipe()
		require.NoError(b.t, err)
		defer from.Close()
		_, err = to.WriteString(value)
		require.NoError(b.t, errors.Join(err, to.Close()))
		b.launcher.ExtraFiles = append(b.launcher.ExtraFiles, from)
		b.launcher.Args = append(b.launcher.Args, "--key", name+"="+strconv.Itoa(2+len(b.launcher.ExtraFiles)))
	}
	if b.watched != nil {
		b.launcher.ExtraFiles = append(b.launcher.ExtraFiles, b.watched)
		b.launcher.Args = append(b.launcher.Args, "--parent-fd", strconv.Itoa(2+len(b.launcher.ExtraFiles)))
	}
	if b.unnamed != nil {
		b.launcher.ExtraFiles = append(b.launcher.ExtraFiles, b.unnamed)
	}
	require.NoError(b.t, b.launcher.Start())
}

func (b *body) kill() {
	if b.launcher != nil && b.launcher.ProcessState == nil {
		_ = b.launcher.Process.Kill()
		_ = b.launcher.Wait()
	}
}

func (b *body) said() string {
	content, _ := os.ReadFile(b.log)
	return string(content)
}

// askToStop has a program of the body stop when it comes to a point first.
func (b *body) askToStop(program, point string) {
	b.t.Helper()
	folder := filepath.Join(b.folder, "stop", program)
	require.NoError(b.t, os.MkdirAll(folder, 0o700))
	require.NoError(b.t, os.WriteFile(filepath.Join(folder, "stop-at"), []byte(point+" 1\n"), 0o600))
}

func (b *body) awaitStopped() {
	b.t.Helper()
	require.Eventually(b.t, func() bool {
		stat, err := os.ReadFile(fmt.Sprintf("/proc/%d/stat", b.launcher.Process.Pid))
		require.NoError(b.t, err)
		return strings.Contains(string(stat), ") T ")
	}, patience, 2*time.Millisecond, "the launcher does not stop: %s", b.said())
}

func (b *body) record(name *launcherv1alpha1.BoxName) string {
	return filepath.Join(b.folder, "launcher", "boxes", name.GetRepeatKey(), strconv.Itoa(int(name.GetSending())))
}

// side is one side's connection to the launcher.
type side struct {
	b    *body
	conn *net.UnixConn
	in   *descriptor.Reader
	id   uint64
	// lock came with the last answer about a unit.
	lock *os.File
}

func (b *body) dial(path string) side {
	b.t.Helper()
	var conn *net.UnixConn
	require.Eventually(b.t, func() bool {
		c, err := net.Dial("unix", path)
		if err == nil {
			conn = c.(*net.UnixConn)
		}
		return err == nil
	}, patience, 5*time.Millisecond, "nobody listens: %s", b.said())
	b.t.Cleanup(func() { _ = conn.Close() })
	return side{b: b, conn: conn, in: descriptor.NewReader(conn)}
}

func (s *side) send(m proto.Message, files ...*os.File) {
	s.b.t.Helper()
	require.NoError(s.b.t, descriptor.Write(s.conn, m, files...))
}

func (s *side) receive(m proto.Message) error {
	s.b.t.Helper()
	require.NoError(s.b.t, s.conn.SetReadDeadline(time.Now().Add(patience)))
	files, err := s.in.Next(m)
	if said, ok := m.(*launcherv1alpha1.LauncherToCore); ok && said.GetUnitChecked() != nil && len(files) == 1 {
		s.lock = files[0]
		return err
	}
	require.Empty(s.b.t, files)
	return err
}

type core struct {
	side
	ended []*launcherv1alpha1.PluginEnded
}

func (b *body) core() *core { return &core{side: b.dial(filepath.Join(b.folder, "launcher.sock"))} }

func (c *core) ask(m *launcherv1alpha1.CoreToLauncher, files ...*os.File) *launcherv1alpha1.LauncherToCore {
	c.b.t.Helper()
	c.id++
	m.Id = c.id
	c.send(m, files...)
	for {
		answer := &launcherv1alpha1.LauncherToCore{}
		require.NoError(c.b.t, c.receive(answer), "%s", c.b.said())
		if answer.GetId() == m.GetId() {
			return answer
		}
		c.ended = append(c.ended, answer.GetPluginEnded())
	}
}

// outside asks for a unit that acts on this machine outside a box. The lock is nil when it may not.
func (c *core) outside() *os.File {
	c.b.t.Helper()
	c.lock = nil
	allowed := c.ask(&launcherv1alpha1.CoreToLauncher{Request: &launcherv1alpha1.CoreToLauncher_CheckUnit{CheckUnit: &launcherv1alpha1.CheckUnit{
		Unit: "arm", Reach: pluginv1alpha1.Reach_REACH_THIS_MACHINE,
	}}}).GetUnitChecked().GetAllowed()
	require.Equal(c.b.t, allowed, c.lock != nil)
	return c.lock
}

// giveUp gives the lock of a unit up as the core does: at once, also when a process that another test is
// starting has the file.
func giveUp(t *testing.T, lock *os.File) {
	t.Helper()
	require.NoError(t, unix.Flock(int(lock.Fd()), unix.LOCK_UN))
	require.NoError(t, lock.Close())
}

// brain asks for a brain with a key. It returns the answer, and our end of the brain's main socket.
func (c *core) brain(instance string) (*launcherv1alpha1.LauncherToCore, *os.File) {
	c.b.t.Helper()
	m, files, ours := c.request("brain", instance, "/usr/bin/bash", "-c", "cat <&6 >&3; env >&3; exec 3>&-; sleep 600")
	m.GetStartPlugin().Key = "model"
	answer := c.ask(m, files...)
	for _, f := range files {
		require.NoError(c.b.t, f.Close())
	}
	return answer, ours
}

func digestOf(t testing.TB, path string) []byte {
	b, err := os.ReadFile(path)
	require.NoError(t, err)
	digest := sha256.Sum256(b)
	return digest[:]
}

// startPlugin asks for the start of a plugin without waiting. ours is the other end of its main socket.
func (c *core) request(name, instance string, command ...string) (m *launcherv1alpha1.CoreToLauncher, files []*os.File, ours *os.File) {
	c.b.t.Helper()
	for range 2 {
		fds, err := unix.Socketpair(unix.AF_UNIX, unix.SOCK_STREAM|unix.SOCK_CLOEXEC, 0)
		require.NoError(c.b.t, err)
		theirs, mine := os.NewFile(uintptr(fds[0]), "theirs"), os.NewFile(uintptr(fds[1]), "ours")
		c.b.t.Cleanup(func() { _, _ = theirs.Close(), mine.Close() })
		files = append(files, theirs)
		if ours == nil {
			ours = mine
		}
	}
	return &launcherv1alpha1.CoreToLauncher{Request: &launcherv1alpha1.CoreToLauncher_StartPlugin{StartPlugin: &launcherv1alpha1.StartPlugin{
		Plugin: name, Instance: instance, Info: &pluginv1alpha1.StartInfo{}, Box: &corev1alpha1.Box{},
		Program: &corev1alpha1.Program{Path: command[0], Arguments: command[1:], Digest: digestOf(c.b.t, command[0])},
	}}}, files, ours
}

func (c *core) hands(instance string) (*launcherv1alpha1.CoreToLauncher, []*os.File) {
	m, files, _ := c.request("hands", instance, "/usr/bin/bash", "-c", "sleep 600")
	m.GetStartPlugin().CommandBox = &corev1alpha1.Box{Folders: []*corev1alpha1.Folder{{Source: c.b.work, Target: "/work", Writable: true}}}
	return m, files
}

func (c *core) startHands(instance string) {
	c.b.t.Helper()
	m, files := c.hands(instance)
	answer := c.ask(m, files...)
	require.NotNil(c.b.t, answer.GetPluginStarted(), "%v", answer)
}

func (c *core) end(plugin, instance string) *launcherv1alpha1.PluginEnded {
	c.b.t.Helper()
	return c.ask(&launcherv1alpha1.CoreToLauncher{Request: &launcherv1alpha1.CoreToLauncher_EndPlugin{EndPlugin: &launcherv1alpha1.EndPlugin{
		Plugin: plugin, Instance: instance,
	}}}).GetPluginEnded()
}

func (c *core) plugins() []*launcherv1alpha1.RunningPlugin {
	c.b.t.Helper()
	return c.ask(&launcherv1alpha1.CoreToLauncher{Request: &launcherv1alpha1.CoreToLauncher_List{List: &launcherv1alpha1.List{}}}).GetListing().GetPlugins()
}

type sandbox struct{ side }

func (b *body) boxes() *sandbox {
	return &sandbox{side: b.dial(filepath.Join(b.folder, "launcher", "door", "boxes.sock"))}
}

func (s *sandbox) ask(m *launcherv1alpha1.SandboxToLauncher) *launcherv1alpha1.LauncherToSandbox {
	s.b.t.Helper()
	s.id++
	m.Id = s.id
	s.send(m)
	for {
		answer := &launcherv1alpha1.LauncherToSandbox{}
		require.NoError(s.b.t, s.receive(answer), "%s", s.b.said())
		if answer.GetId() == m.GetId() {
			return answer
		}
	}
}

func opening(name *launcherv1alpha1.BoxName, script string) *launcherv1alpha1.SandboxToLauncher {
	return &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_OpenBox{OpenBox: &launcherv1alpha1.OpenBox{
		Name: name, Command: []string{"bash", "-c", script}, MaxOutputBytes: 1 << 20, StartWithin: durationpb.New(time.Minute),
	}}}
}

func (s *sandbox) look(name *launcherv1alpha1.BoxName) *launcherv1alpha1.BoxState {
	s.b.t.Helper()
	return s.ask(&launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_LookAtBox{LookAtBox: &launcherv1alpha1.LookAtBox{Name: name}}}).GetBoxState()
}

func (s *sandbox) list() []*launcherv1alpha1.BoxState {
	s.b.t.Helper()
	return s.ask(&launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_ListBoxes{ListBoxes: &launcherv1alpha1.ListBoxes{}}}).GetBoxListing().GetBoxes()
}

func (s *sandbox) await(name *launcherv1alpha1.BoxName) *launcherv1alpha1.BoxState {
	s.b.t.Helper()
	var last *launcherv1alpha1.BoxState
	require.Eventually(s.b.t, func() bool {
		for _, state := range s.list() {
			if proto.Equal(state.GetName(), name) {
				last = state
			}
		}
		return last.GetEnded() != nil || last.GetNotStarted() != nil
	}, patience, 10*time.Millisecond)
	return last
}

func (b *body) ran() int {
	content, err := os.ReadFile(filepath.Join(b.work, "ran"))
	if !os.IsNotExist(err) {
		require.NoError(b.t, err)
	}
	return strings.Count(string(content), "ran\n")
}

const ranScript = "echo ran >> /work/ran"

// holdSupervisor opens a box whose supervisor stands still at a point.
func (b *body) holdSupervisor(boxes *sandbox, name *launcherv1alpha1.BoxName, point string) {
	b.t.Helper()
	b.askToStop("supervisor", point)
	require.NotNil(b.t, boxes.ask(opening(name, ranScript)).GetBoxOpened())
	require.NoError(b.t, os.RemoveAll(filepath.Join(b.folder, "stop")))
	require.Eventually(b.t, func() bool {
		_, err := os.Stat(filepath.Join(b.record(name), "stopped-at"))
		return err == nil
	}, patience, 2*time.Millisecond, "the supervisor does not stop: %s", b.said())
}

func (b *body) releaseSupervisor(name *launcherv1alpha1.BoxName) {
	b.t.Helper()
	require.NoError(b.t, os.Remove(filepath.Join(b.record(name), "stop-at")))
}

func TestLauncher_NoCommandRunsTwiceWhereverItIsKilled(t *testing.T) {
	t.Parallel()
	const once = -1
	for point, runs := range map[string]int{
		"box-name.before": 0, "box-name.after": 0, "output-file.before": 0, "output-file.after": 0,
		// The supervisor is on its way, and either it or the question comes first.
		"box-process.after":            once,
		"supervisor-start-mark.before": 0, "supervisor-start-mark.after": 1, "supervisor-command.after": 1,
		"supervisor-output.after": 1, "supervisor-end.before": 1, "supervisor-end.after": 1,
	} {
		t.Run(point, func(t *testing.T) {
			t.Parallel()
			b := newBody(t)
			b.start()
			b.core().startHands("first")
			boxes, name := b.boxes(), &launcherv1alpha1.BoxName{RepeatKey: "crash", Sending: 1}
			held := strings.HasPrefix(point, "supervisor")
			if held {
				b.holdSupervisor(boxes, name, point)
			} else {
				b.askToStop("launcher", point)
				boxes.send(opening(name, ranScript))
				b.awaitStopped()
				require.NoError(t, os.RemoveAll(filepath.Join(b.folder, "stop")))
			}
			b.kill()

			b.start()
			boxes = b.boxes()
			state := boxes.look(name)
			require.NotNil(t, state)
			if held {
				b.releaseSupervisor(name)
			}
			if runs == 1 {
				require.Nil(t, state.GetNotStarted(), "%v", state)
			}
			last := boxes.await(name)
			told := 0
			if last.GetEnded() != nil {
				told = 1
				assert.NotNil(t, last.GetEnded().GetHow())
				assert.Nil(t, last.GetEnded().GetLost())
			}
			if runs != once {
				require.Equal(t, runs, told, "%v", last)
			}
			// The core sends it again under the same name, which must not start it.
			again := boxes.ask(opening(name, ranScript))
			require.NotNil(t, again.GetBoxExists(), "%v", again)
			assert.Equal(t, told, b.ran(), "what was told is what happened")
			next := &launcherv1alpha1.BoxName{RepeatKey: "crash", Sending: 2}
			require.NotNil(t, boxes.ask(opening(next, ranScript)).GetBoxOpened(), "the control: under the next number it runs")
			require.NotNil(t, boxes.await(next).GetEnded())
			assert.Equal(t, told+1, b.ran())
		})
	}
}

func TestLauncher_NoPluginRunsTwiceWhereverItIsKilled(t *testing.T) {
	t.Parallel()
	for _, point := range []string{"plugin-order.before", "plugin-order.after", "plugin-name.after", "plugin-process.after"} {
		t.Run(point, func(t *testing.T) {
			t.Parallel()
			b := newBody(t)
			b.start()
			core := b.core()
			b.askToStop("launcher", point)
			m, files := core.hands("first")
			core.send(m, files...)
			b.awaitStopped()
			require.NoError(t, os.RemoveAll(filepath.Join(b.folder, "stop")))
			b.kill()

			b.start()
			core = b.core()
			// The core got no answer and asks what runs.
			for _, p := range core.plugins() {
				require.Equal(t, "first", p.GetInstance())
				core.end("hands", "first")
			}
			core.startHands("second")
			require.Len(t, core.plugins(), 1)
			assert.Equal(t, "second", core.plugins()[0].GetInstance())
		})
	}
}

func TestLauncher_AStopBeforeTheStartMarkKeepsTheCommandFromStarting(t *testing.T) {
	t.Parallel()
	for _, why := range []string{"cancel", "halt"} {
		t.Run(why, func(t *testing.T) {
			t.Parallel()
			b := newBody(t)
			b.start()
			b.core().startHands("first")
			boxes, name := b.boxes(), &launcherv1alpha1.BoxName{RepeatKey: "stopped", Sending: 1}
			b.holdSupervisor(boxes, name, "supervisor-start-mark.before")
			state := boxes.ask(&launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_SignalBox{SignalBox: &launcherv1alpha1.SignalBox{
				Name: name, Signal: 15, KillAfterMs: 100, Why: why,
			}}}).GetBoxState()
			require.Equal(t, launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_CANCELLED, state.GetNotStarted().GetCause())
			b.releaseSupervisor(name)
			// Its supervisor has gone when nobody holds its record any more.
			alive, err := os.OpenFile(filepath.Join(b.record(name), "alive"), os.O_RDWR, 0)
			require.NoError(t, err)
			defer alive.Close()
			require.Eventually(t, func() bool {
				lock := unix.Flock_t{Type: unix.F_WRLCK}
				require.NoError(t, unix.FcntlFlock(alive.Fd(), unix.F_GETLK, &lock))
				return lock.Type == unix.F_UNLCK
			}, patience, 5*time.Millisecond)
			assert.Zero(t, b.ran())
			assert.NotNil(t, boxes.look(name).GetNotStarted())
		})
	}
}

func TestLauncher_APluginFindsItsOwnStopFileAndACommandFindsNone(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.start()
	b.askToStop("one", "intent.before")
	b.askToStop("other", "answer.before")
	b.askToStop("supervisor", "no-such-point")
	core := b.core()
	m, files, ours := core.request("one", "first", "/usr/bin/bash", "-c", "cat /run/adam/stop/* >&3; { echo x > /run/adam/stop/f; } 2>/dev/null && echo written >&3; exec 3>&-")
	require.NotNil(t, core.ask(m, files...).GetPluginStarted())
	for _, f := range files {
		require.NoError(t, f.Close())
	}
	said, err := io.ReadAll(ours)
	require.NoError(t, err)
	assert.Equal(t, "intent.before 1\n", string(said))
	core.startHands("first")
	boxes, name := b.boxes(), &launcherv1alpha1.BoxName{RepeatKey: "looks", Sending: 1}
	require.NotNil(t, boxes.ask(opening(name, "find /run -name 'stop*' 2>/dev/null; ls /proc/*/fd/4/ 2>/dev/null; true")).GetBoxOpened())
	require.NotNil(t, boxes.await(name).GetEnded())
	require.FileExists(t, filepath.Join(b.record(name), "stop-at"), "the control: its supervisor has it")
	seen, err := os.ReadFile(filepath.Join(b.folder, "launcher", "outputs", "looks.1.log"))
	require.NoError(t, err)
	assert.Empty(t, string(seen))
}

func TestLauncher_AnswersBeforeItTellsWhatFollowed(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.start()
	core := b.core()
	for n := range 10 {
		m, files, _ := core.request("short", "start-"+strconv.Itoa(n), "/usr/bin/true")
		require.NotNil(t, core.ask(m, files...).GetPluginStarted())
		require.Empty(t, core.ended, "the end came before the start")
		ended := &launcherv1alpha1.LauncherToCore{}
		require.NoError(t, core.receive(ended))
		require.Equal(t, "start-"+strconv.Itoa(n), ended.GetPluginEnded().GetInstance())
	}
}

func TestLauncher_ANewConnectionTakesThePlaceOfTheOneBefore(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.keys = map[string]string{"model": "the-key\n"}
	b.start()
	first := b.core()
	lock := first.outside()
	require.NotNil(t, lock)
	refused, _ := first.brain("first")
	require.Contains(t, refused.GetPluginNotStarted().GetReason(), "outside a box")

	second := b.core()
	require.Empty(t, second.plugins())
	require.ErrorIs(t, first.receive(&launcherv1alpha1.LauncherToCore{}), io.EOF)
	// The first has the unit for as long as it lives.
	refused, _ = second.brain("second")
	require.Contains(t, refused.GetPluginNotStarted().GetReason(), "outside a box")
	giveUp(t, lock)
	started, ours := second.brain("third")
	require.NotNil(t, started.GetPluginStarted(), "%v", started)
	assert.Nil(t, second.outside())
	// The key is what the file held, without the newline at its end.
	said := make([]byte, 4096)
	n, err := io.ReadAtLeast(ours, said, len("the-key"))
	require.NoError(t, err)
	assert.True(t, strings.HasPrefix(string(said[:n]), "the-key"), "%q", said[:n])
	assert.NotContains(t, string(said[:n]), "the-key\n")
}

func TestLauncher_AUnitOutsideKeepsBrainsWithAKeyOutForAsLongAsItsCoreLives(t *testing.T) {
	t.Parallel()
	for name, end := range map[string]func(*testing.T, *body){
		"the launcher is closed": func(t *testing.T, b *body) {
			require.NoError(t, b.launcher.Process.Signal(syscall.SIGTERM))
			require.NoError(t, b.launcher.Wait(), "%s", b.said())
		},
		"the launcher is killed": func(_ *testing.T, b *body) { b.kill() },
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			one := newBody(t)
			two := bodyAt(t, filepath.Dir(filepath.Dir(one.folder)), "two")
			for _, b := range []*body{one, two} {
				b.keys = map[string]string{"model": "the-key"}
				b.start()
			}
			beside := two.core()
			refused := func(c *core, instance string) {
				t.Helper()
				answer, _ := c.brain(instance)
				require.Contains(t, answer.GetPluginNotStarted().GetReason(), "outside a box")
			}
			lock := one.core().outside()
			require.NotNil(t, lock)
			refused(beside, "one")

			end(t, one)
			refused(beside, "two")

			one.start()
			core := one.core()
			refused(core, "one")
			refused(beside, "three")
			// The lock of a later answer takes the place of the one before.
			later := core.outside()
			require.NotNil(t, later)
			giveUp(t, lock)
			refused(beside, "four")

			giveUp(t, later)
			started, _ := beside.brain("five")
			require.NotNil(t, started.GetPluginStarted(), "%v", started)
			require.Nil(t, core.outside())
		})
	}
}

func TestLauncher_NeitherItNorAPluginKeepsTheLockOfAUnit(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.start()
	core := b.core()
	lock := core.outside()
	require.NotNil(t, lock)
	core.startHands("first")
	free := func() bool {
		f, err := os.Open(filepath.Join(filepath.Dir(b.folder), ".machine", "outside"))
		require.NoError(t, err)
		defer f.Close()
		return unix.Flock(int(f.Fd()), unix.LOCK_EX|unix.LOCK_NB) == nil
	}
	require.False(t, free(), "the control")

	// Only closed, so that any other that has the file would keep the lock. A process that another test
	// is starting has it for a moment.
	require.NoError(t, lock.Close())
	assert.Eventually(t, free, patience, 5*time.Millisecond)
	require.Len(t, core.plugins(), 1, "the plugin runs")
}

func TestLauncher_KeepsItselfToItself(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.keys = map[string]string{"model": "the-key"}
	// Of this test too, since a limit that is 0 already proves nothing.
	var limit unix.Rlimit
	require.NoError(t, unix.Getrlimit(unix.RLIMIT_CORE, &limit))
	limit.Cur = limit.Max
	require.NotZero(t, limit.Cur)
	require.NoError(t, unix.Setrlimit(unix.RLIMIT_CORE, &limit))
	b.start()
	b.core()
	root := fmt.Sprintf("/proc/%d/", b.launcher.Process.Pid)
	for _, name := range []string{"environ", "mem"} {
		_, err := os.Open(root + name)
		require.ErrorIs(t, err, os.ErrPermission, "another program of the person reads its %s", name)
	}
	limits, err := os.ReadFile(root + "limits")
	require.NoError(t, err)
	assert.Regexp(t, `Max core file size +0 +0 `, string(limits))
	for _, path := range []string{"launcher.sock", "launcher/door/boxes.sock"} {
		info, err := os.Stat(filepath.Join(b.folder, path))
		require.NoError(t, err)
		assert.Equal(t, os.FileMode(0o600), info.Mode().Perm())
	}
}

func TestLauncher_WhatRunsOutlivesItsEnd(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.start()
	b.core().startHands("first")
	require.NoError(t, b.launcher.Process.Signal(syscall.SIGTERM))
	require.NoError(t, b.launcher.Wait(), "%s", b.said())
	b.start()
	core := b.core()
	require.Len(t, core.plugins(), 1)
	assert.Equal(t, int32(9), core.end("hands", "first").GetEnd().GetSignal())
	assert.Empty(t, core.plugins())
}

func TestLauncher_ComesUpAgainBesideWhatADeadOneLeft(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	path, err := binary()
	require.NoError(t, err)
	real := os.Getenv("ADAM_SLUICE")
	require.NotEmpty(t, real, "ADAM_SLUICE is the path of a sluice, which make fetch-sluice brings")
	at := t.TempDir()
	b.program = filepath.Join(at, "adam-launcher")
	require.NoError(t, os.Link(path, b.program))
	require.NoError(t, os.Symlink(real, filepath.Join(at, "sluice")))
	b.start()
	core := b.core()
	m, files := core.hands("first")
	m.GetStartPlugin().GetCommandBox().Hosts = []string{"code.invalid:443"}
	answer := core.ask(m, files...)
	require.NotNil(t, answer.GetPluginStarted(), "%v", answer)
	boxes, name := b.boxes(), &launcherv1alpha1.BoxName{RepeatKey: "long", Sending: 1}
	require.NotNil(t, boxes.ask(opening(name, "sleep 600")).GetBoxOpened())
	require.Eventually(t, func() bool {
		list := boxes.list()
		return len(list) == 1 && list[0].GetRunning() != nil
	}, patience, 5*time.Millisecond)

	b.kill()
	conn, err := net.Dial("unix", filepath.Join(b.folder, "sluice", "control.sock"))
	require.NoError(t, err, "the control: its sluice is left")
	require.NoError(t, conn.Close())
	b.start()
	require.Len(t, b.core().plugins(), 1)
	assert.NotNil(t, b.boxes().look(name).GetRunning(), "%s", b.said())
}

// parent has the launcher started with the reading end of a pipe, and returns the writing end.
func (b *body) parent() *os.File {
	from, to, err := os.Pipe()
	require.NoError(b.t, err)
	b.t.Cleanup(func() { _ = to.Close() })
	b.watched = from
	b.start()
	b.watched = nil
	require.NoError(b.t, from.Close())
	return to
}

func TestLauncher_EndsWithItsParent(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	parent := b.parent()
	b.core().startHands("first")
	_, err := parent.WriteString("not an end")
	require.NoError(t, err)
	require.Len(t, b.core().plugins(), 1, "what is written into the pipe is not its end")
	require.NoError(t, parent.Close())
	ended := make(chan error, 1)
	go func() { ended <- b.launcher.Wait() }()
	select {
	case err := <-ended:
		require.NoError(t, err, "%s", b.said())
	case <-time.After(patience):
		t.Fatal("it goes on without its parent")
	}
	b.start()
	assert.Len(t, b.core().plugins(), 1, "as after SIGTERM, what ran goes on")
}

func TestLauncher_NothingItStartsHoldsWhatItInherited(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	from, unnamed, err := os.Pipe()
	require.NoError(t, err)
	defer unnamed.Close()
	b.unnamed = from
	parent := b.parent()
	b.unnamed = nil
	require.NoError(t, from.Close())
	core := b.core()
	core.startHands("first")
	boxes, name := b.boxes(), &launcherv1alpha1.BoxName{RepeatKey: "long", Sending: 1}
	require.NotNil(t, boxes.ask(opening(name, "sleep 600")).GetBoxOpened())
	require.Eventually(t, func() bool {
		list := boxes.list()
		return len(list) == 1 && list[0].GetRunning() != nil
	}, patience, 5*time.Millisecond)
	// A pipe that a process still reads from takes what is written. The launcher keeps what was named to it.
	_, err = parent.WriteString("x")
	require.NoError(t, err)
	_, err = unnamed.WriteString("x")
	require.ErrorIs(t, err, syscall.EPIPE)
	b.kill()
	_, err = parent.WriteString("x")
	require.ErrorIs(t, err, syscall.EPIPE)
	b.start()
	assert.NotNil(t, b.boxes().look(name).GetRunning(), "the command still ran")
}

func TestLauncher_IsNotStartedWrongly(t *testing.T) {
	t.Parallel()
	path, err := binary()
	require.NoError(t, err)
	for want, args := range map[string][]string{
		"--dir has to be there": {}, "takes --dir": {"--dir", "x", "y"}, "descriptor from 3 on": {"--dir", "x", "--key", "a=0"},
		"bad file descriptor": {"--dir", "x", "--key", "a=77"}, "--parent-fd: bad file descriptor": {"--dir", "x", "--parent-fd", "77"},
		"--parent-fd is not a descriptor from 3 on": {"--dir", "x", "--parent-fd", "0"}, "no such file": {"--dir", "/nowhere/at/all"},
	} {
		ctx, stop := context.WithTimeout(t.Context(), patience)
		out, err := exec.CommandContext(ctx, path, args...).CombinedOutput()
		stop()
		require.Error(t, err)
		assert.Contains(t, string(out), want)
	}
}

func TestLauncher_MakesNoBodyForAMistypedFolder(t *testing.T) {
	t.Parallel()
	path, err := binary()
	require.NoError(t, err)
	content, err := os.ReadFile(path)
	require.NoError(t, err)
	at, err := os.MkdirTemp(folderOfTests, "") // short enough for the path of a socket
	require.NoError(t, err)
	program, body := filepath.Join(at, "adam-launcher"), filepath.Join(at, "bodies", "mistyped")
	require.NoError(t, writeProgram(program, content))
	// With one beside it the launcher has more to make.
	require.NoError(t, os.WriteFile(filepath.Join(at, "sluice"), content, 0o700))
	// Nor does it write in a folder that others open, which is no body's.
	open := filepath.Join(at, "open")
	require.NoError(t, os.Mkdir(open, 0o755))
	require.NoError(t, os.Mkdir(filepath.Dir(body), 0o700))
	for folder, want := range map[string]string{body: "no such file", open: "its owner alone opens"} {
		ctx, stop := context.WithTimeout(t.Context(), patience)
		out, err := exec.CommandContext(ctx, program, "--dir", folder).CombinedOutput()
		stop()
		require.Error(t, err)
		assert.Contains(t, string(out), want)
	}
	assert.NoDirExists(t, body)
	entries, err := os.ReadDir(open)
	require.NoError(t, err)
	assert.Empty(t, entries)
}

func TestLauncher_GivesTheCoreItsWeight(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.environment = []string{"XDG_RUNTIME_DIR=" + os.Getenv("XDG_RUNTIME_DIR"), "DBUS_SESSION_BUS_ADDRESS=" + os.Getenv("DBUS_SESSION_BUS_ADDRESS")}
	b.start()
	require.Eventually(t, func() bool {
		_, err := os.Stat(filepath.Join(b.folder, "launcher.sock"))
		return err == nil
	}, patience, 5*time.Millisecond, "%s", b.said())
	b.environment = nil
	self, err := os.Executable()
	require.NoError(t, err)
	// In a scope of its own, since a core within a service keeps the weight of that, and tests may run in one.
	core := exec.Command("systemd-run", "--user", "--scope", "--quiet", "--collect", self, "core", filepath.Join(b.folder, "launcher.sock"))
	require.NoError(t, core.Start())
	defer func() { _, _ = core.Process.Kill(), core.Wait() }()
	require.Eventually(t, func() bool {
		group, err := os.ReadFile(fmt.Sprintf("/proc/%d/cgroup", core.Process.Pid))
		require.NoError(t, err)
		weight, _ := os.ReadFile(filepath.Join("/sys/fs/cgroup", strings.TrimSpace(strings.TrimPrefix(string(group), "0::")), "cpu.weight"))
		return string(weight) == "1000\n"
	}, patience, 20*time.Millisecond, "%s", b.said())
}

// holdPlugin asks for the start of a plugin whose supervisor stands still at a point, and returns its
// record. It is the start with that number of this launcher.
func (b *body) holdPlugin(core *core, number int, m *launcherv1alpha1.CoreToLauncher, files []*os.File, point string) string {
	b.t.Helper()
	b.askToStop("launcher", "plugin-name.after")
	require.NoError(b.t, os.WriteFile(filepath.Join(b.folder, "stop", "launcher", "stop-at"), fmt.Appendf(nil, "plugin-name.after %d\n", number), 0o600))
	core.send(m, files...)
	b.awaitStopped()
	record := filepath.Join(b.folder, "launcher", "plugins", m.GetStartPlugin().GetPlugin(), m.GetStartPlugin().GetInstance())
	require.NoError(b.t, os.WriteFile(filepath.Join(record, "stop-at"), []byte(point+" 1\n"), 0o600))
	require.NoError(b.t, os.RemoveAll(filepath.Join(b.folder, "stop")))
	require.NoError(b.t, b.launcher.Process.Signal(syscall.SIGCONT))
	require.Eventually(b.t, func() bool {
		_, err := os.Stat(filepath.Join(record, "stopped-at"))
		return err == nil
	}, patience, 2*time.Millisecond, "the supervisor does not stop: %s", b.said())
	return record
}

func TestLauncher_AnswersWhileAPluginStarts(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.start()
	core := b.core()
	core.startHands("first")
	m, files, _ := core.request("slow", "first", "/usr/bin/sleep", "600")
	m.Id = 1000
	record := b.holdPlugin(core, 2, m, files, "supervisor-start-mark.before")
	list := core.plugins()
	require.Len(t, list, 1, "what is still on its way is not there")
	assert.Equal(t, "hands", list[0].GetPlugin())
	assert.Equal(t, int32(9), core.end("hands", "first").GetEnd().GetSignal(), "another ends in the meantime")
	// An end that comes before its plugin had its turn to start waits for it. Otherwise the plugin would
	// run after the core was told of its end.
	behind, files, _ := core.request("behind", "first", "/usr/bin/sleep", "600")
	behind.Id = 1001
	core.send(behind, files...)
	for n, plugin := range []string{"slow", "behind"} {
		core.send(&launcherv1alpha1.CoreToLauncher{Id: 1002 + uint64(n), Request: &launcherv1alpha1.CoreToLauncher_EndPlugin{
			EndPlugin: &launcherv1alpha1.EndPlugin{Plugin: plugin, Instance: "first"},
		}})
	}
	require.NoError(t, os.Remove(filepath.Join(record, "stop-at")))
	var order []uint64
	for range 4 {
		answer := &launcherv1alpha1.LauncherToCore{}
		require.NoError(t, core.receive(answer))
		order = append(order, answer.GetId())
	}
	assert.ElementsMatch(t, []uint64{1000, 1001, 1002, 1003}, order)
	assert.Less(t, slices.Index(order, 1000), slices.Index(order, 1002))
	assert.Less(t, slices.Index(order, 1001), slices.Index(order, 1003))
	assert.Empty(t, core.plugins())
}

func TestLauncher_APluginThatNeverRanLeavesTheListOfTheNext(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.start()
	core := b.core()
	m, files, _ := core.request("one", "first", "/etc/hostname")
	record := b.holdPlugin(core, 1, m, files, "supervisor-start-mark.after")
	b.kill()
	b.start()
	core = b.core()
	require.Len(t, core.plugins(), 1, "it has the mark, so it may run")
	require.NoError(t, os.Remove(filepath.Join(record, "stop-at")))
	require.Eventually(t, func() bool { return len(core.plugins()) == 0 }, patience, 5*time.Millisecond)
	require.Len(t, core.ended, 1, "and its end is told")
	m, files, _ = core.request("one", "second", "/usr/bin/sleep", "600")
	require.NotNil(t, core.ask(m, files...).GetPluginStarted())
}

func TestLauncher_NoCommandReplacesTheProgramOfTheCoreOrTheCommandLine(t *testing.T) {
	t.Parallel()
	self, err := os.Executable()
	require.NoError(t, err)
	// This test is both.
	for _, commandLine := range []bool{false, true} {
		b := newBody(t)
		if commandLine {
			b.parent()
		} else {
			b.start()
		}
		core := b.core()
		m, files := core.hands("first")
		m.GetStartPlugin().GetCommandBox().GetFolders()[0].Source = filepath.Dir(self)
		reason := core.ask(m, files...).GetPluginNotStarted().GetReason()
		assert.Contains(t, reason, "of the core")
		assert.Equal(t, commandLine, strings.Contains(reason, "of the command line"), reason)
	}
}

func TestLauncher_NoCommandReplacesALinkToItsProgram(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	path, err := binary()
	require.NoError(t, err)
	b.program = filepath.Join(b.work, "adam-launcher")
	require.NoError(t, os.Symlink(path, b.program))
	b.start()
	core := b.core()
	m, files := core.hands("writes")
	assert.Contains(t, core.ask(m, files...).GetPluginNotStarted().GetReason(), "program of the launcher")
}

func TestLauncher_NoCommandReplacesItsProgram(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	path, err := binary()
	require.NoError(t, err)
	b.program = filepath.Join(b.work, "bin", "adam-launcher")
	require.NoError(t, os.Mkdir(filepath.Dir(b.program), 0o700))
	content, err := os.ReadFile(path)
	require.NoError(t, err)
	require.NoError(t, writeProgram(b.program, content))
	b.start()
	core := b.core()
	for n, target := range []string{b.work, "/work"} {
		m, files := core.hands(fmt.Sprintf("writes-%d", n))
		m.GetStartPlugin().GetCommandBox().GetFolders()[0].Target = target
		assert.Contains(t, core.ask(m, files...).GetPluginNotStarted().GetReason(), "program of the launcher", target)
	}
	m, files := core.hands("reads")
	m.GetStartPlugin().GetCommandBox().Folders = []*corev1alpha1.Folder{{Source: b.work, Target: b.work}}
	require.NotNil(t, core.ask(m, files...).GetPluginStarted())
	boxes, name := b.boxes(), &launcherv1alpha1.BoxName{RepeatKey: "takes", Sending: 1}
	require.NotNil(t, boxes.ask(opening(name, "mv bin/adam-launcher bin/old || cp /bin/true bin/adam-launcher")).GetBoxOpened())
	assert.NotZero(t, boxes.await(name).GetEnded().GetExitStatus())
	assert.Equal(t, digestOf(t, path), digestOf(t, b.program))
}
