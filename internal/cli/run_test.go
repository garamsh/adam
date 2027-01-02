package cli_test

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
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

	"github.com/garamsh/adam/internal/cli"
)

type output struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (o *output) Write(p []byte) (int, error) {
	o.mu.Lock()
	defer o.mu.Unlock()
	return o.b.Write(p)
}

func (o *output) String() string {
	o.mu.Lock()
	defer o.mu.Unlock()
	return o.b.String()
}

// machine is one person's PC for a test.
type machine struct {
	t      *testing.T
	dir    string
	body   string
	spec   string
	timing cli.Timing
	// stateHome is XDG_STATE_HOME.
	stateHome string
}

func quick() cli.Timing {
	timing := cli.DefaultTiming()
	timing.Probe = 500 * time.Millisecond
	timing.Hang = 2 * time.Second
	timing.StartProbe = 20 * time.Millisecond
	timing.MinDelay = 20 * time.Millisecond
	timing.MaxDelay = 100 * time.Millisecond
	timing.StopWait = 5 * time.Second
	return timing
}

const demo = "name: demo\n"

// newMachine makes a home with the two programs and a spec in it.
func newMachine(t *testing.T, spec string) *machine {
	t.Helper()
	// Short, since the path of a socket has at most 103 bytes.
	dir, err := os.MkdirTemp("", "a")
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, os.RemoveAll(dir)) })
	test, err := os.Executable()
	require.NoError(t, err)
	libexec := filepath.Join(dir, "libexec", "adam")
	require.NoError(t, os.MkdirAll(libexec, 0o700))
	for _, name := range []string{"adam-core", "adam-launcher"} {
		require.NoError(t, os.Symlink(test, filepath.Join(libexec, name)))
	}
	m := &machine{
		t:      t,
		dir:    dir,
		body:   filepath.Join(dir, "state", "adam", "demo"),
		spec:   filepath.Join(dir, "spec.yaml"),
		timing: quick(),

		stateHome: filepath.Join(dir, "state"),
	}
	m.write("spec.yaml", spec)
	return m
}

func (m *machine) write(name, content string) string {
	m.t.Helper()
	path := filepath.Join(m.dir, name)
	require.NoError(m.t, os.MkdirAll(filepath.Dir(path), 0o700))
	require.NoError(m.t, os.WriteFile(path, []byte(content), 0o600))
	return path
}

func (m *machine) app(stdout, stderr *output) cli.App {
	return cli.App{
		Stdout:     stdout,
		Stderr:     stderr,
		Home:       filepath.Join(m.dir, "home"),
		StateHome:  m.stateHome,
		Executable: filepath.Join(m.dir, "bin", "adam"),
		Bubblewrap: filepath.Join(m.dir, "system", "bwrap"),
		Version:    "v0.1.0-dev.1",
		Timing:     m.timing,
	}
}

// call runs one command to its end.
func (m *machine) call(args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(m.t.Context(), 40*time.Second)
	defer cancel()
	var stdout, stderr output
	err := m.app(&stdout, &stderr).Run(ctx, args)
	return stdout.String() + stderr.String(), err
}

// running is an `adam run` in the background.
type running struct {
	stderr output
	done   chan error
}

// run starts the body and returns when the core has taken the spec.
func (m *machine) run(args ...string) *running {
	m.t.Helper()
	r := m.begin(args...)
	require.Eventually(m.t, func() bool {
		return strings.Contains(r.stderr.String(), "runs with revision")
	}, 30*time.Second, 10*time.Millisecond, "the body did not start: %s", &r.stderr)
	m.awaitBothStarts()
	return r
}

// begin starts `adam run` without waiting for anything.
func (m *machine) begin(args ...string) *running {
	m.t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	r := &running{done: make(chan error, 1)}
	app := m.app(&output{}, &r.stderr)
	finished := make(chan struct{})
	go func() {
		defer close(finished)
		r.done <- app.Run(ctx, append([]string{"run", m.spec}, args...))
	}()
	m.t.Cleanup(func() {
		cancel()
		<-finished
		if m.t.Failed() {
			m.t.Log(r.stderr.String())
		}
	})
	return r
}

// starts reads the starts of one of the two programs that are written in full.
func (m *machine) starts(program string) []started {
	m.t.Helper()
	text, err := os.ReadFile(filepath.Join(m.body, program, "starts"))
	if !errors.Is(err, os.ErrNotExist) {
		require.NoError(m.t, err)
	}
	var all []started
	for line := range strings.Lines(string(text)) {
		if !strings.HasSuffix(line, "\n") {
			break
		}
		var one started
		require.NoError(m.t, json.Unmarshal([]byte(line), &one))
		all = append(all, one)
	}
	return all
}

// awaitStart waits until the program has been started count times.
func (m *machine) awaitStart(program string, count int, within time.Duration) {
	m.t.Helper()
	require.Eventually(m.t, func() bool { return len(m.starts(program)) >= count }, within, 20*time.Millisecond,
		"the %s was not started %d times", program, count)
}

// awaitBothStarts waits until each program has written its first start. A program answers before
// it has written it, so the body can run while the file is not there yet.
func (m *machine) awaitBothStarts() {
	m.t.Helper()
	m.awaitStart("core", 1, 10*time.Second)
	m.awaitStart("launcher", 1, 10*time.Second)
}

// follower is an `adam events` in the background.
type follower struct {
	stdout, stderr output
	stop           func()
}

func (m *machine) follow(args ...string) *follower {
	m.t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	f := &follower{}
	app := m.app(&f.stdout, &f.stderr)
	done := make(chan error, 1)
	go func() { done <- app.Run(ctx, append([]string{"events", "demo"}, args...)) }()
	f.stop = sync.OnceFunc(func() {
		cancel()
		assert.NoError(m.t, <-done)
	})
	m.t.Cleanup(f.stop)
	return f
}

// ids are the cursors of the events shown with --json.
func (f *follower) ids(t *testing.T) []int {
	t.Helper()
	var ids []int
	for line := range strings.Lines(f.stdout.String()) {
		var event struct {
			ID string `json:"id"`
		}
		require.NoError(t, json.Unmarshal([]byte(line), &event))
		id, err := strconv.Atoi(event.ID)
		require.NoError(t, err)
		ids = append(ids, id)
	}
	return ids
}

func await(t *testing.T, out *output, text string) {
	t.Helper()
	require.Eventually(t, func() bool { return strings.Contains(out.String(), text) },
		10*time.Second, 10*time.Millisecond, "not shown: %q in %s", text, out)
}

func TestBodyIsStartedTalkedToHaltedResumedStoppedAndStartedAgain(t *testing.T) {
	m := newMachine(t, demo)
	first := m.run()
	assert.Contains(t, first.stderr.String(), "No approval stands")

	shown, err := m.call("say", "demo", "fix", "the test")
	require.NoError(t, err)
	assert.Contains(t, shown, "taken as input 1")

	follow := m.follow()
	await(t, &follow.stdout, "said: echo: fix the test")
	follow.stop()

	shown, err = m.call("halt", "demo")
	require.NoError(t, err)
	assert.Contains(t, shown, "adam resume demo 1")
	shown, err = m.call("status", "demo")
	require.NoError(t, err)
	assert.Contains(t, shown, "halted by host, halt 1")

	_, err = m.call("halt", "demo")
	require.NoError(t, err)
	_, err = m.call("resume", "demo", "1")
	require.ErrorContains(t, err, "halt 1 is not the newest")
	require.ErrorContains(t, err, "halt 2")
	shown, err = m.call("resume", "demo", "2")
	require.NoError(t, err)
	assert.Contains(t, shown, "demo goes on")

	shown, err = m.call("stop", "demo")
	require.NoError(t, err)
	assert.Contains(t, shown, "demo is stopped")
	require.NoError(t, <-first.done)
	for _, program := range []string{"core", "launcher"} {
		for _, start := range m.starts(program) {
			assert.ErrorIs(t, syscall.Kill(start.PID, 0), syscall.ESRCH, "the %s still runs", program)
		}
	}
	_, err = m.call("status", "demo")
	require.ErrorContains(t, err, "demo does not run")

	m.run()
	shown, err = m.call("status", "demo")
	require.NoError(t, err)
	assert.Contains(t, shown, "spec revision 1, last event 4", "what was there before is there again")
}

func TestEventsGoOnFromTheKeptPlace(t *testing.T) {
	m := newMachine(t, demo)
	first := m.run()
	say := func(text string) {
		t.Helper()
		_, err := m.call("say", "demo", text)
		require.NoError(t, err)
	}

	say("one")
	before := m.follow("--json")
	require.Eventually(t, func() bool { return len(before.ids(t)) == 2 }, 10*time.Second, 10*time.Millisecond)
	before.stop()

	say("two")
	_, err := m.call("stop", "demo")
	require.NoError(t, err)
	require.NoError(t, <-first.done)
	m.run()
	say("three")

	after := m.follow("--json")
	require.Eventually(t, func() bool { return len(after.ids(t)) >= 4 }, 10*time.Second, 10*time.Millisecond)
	assert.Equal(t, []int{1, 2, 3, 4, 5, 6}, append(before.ids(t), after.ids(t)...))

	_, err = m.call("events", "demo")
	require.ErrorContains(t, err, "another `adam events` follows")

	beside := m.follow("--after", "4", "--json")
	require.Eventually(t, func() bool { return len(beside.ids(t)) == 2 }, 10*time.Second, 10*time.Millisecond)
	assert.Equal(t, []int{5, 6}, beside.ids(t))
}

func TestEventsGoOnAfterTheCoreWasStartedAnew(t *testing.T) {
	m := newMachine(t, demo)
	m.run()
	_, err := m.call("say", "demo", "one")
	require.NoError(t, err)
	follow := m.follow("--json")
	require.Eventually(t, func() bool { return len(follow.ids(t)) == 2 }, 10*time.Second, 10*time.Millisecond)

	require.NoError(t, syscall.Kill(m.starts("core")[0].PID, syscall.SIGKILL))
	m.awaitStart("core", 2, 10*time.Second)
	_, err = m.call("say", "demo", "two")
	require.NoError(t, err)

	require.Eventually(t, func() bool { return len(follow.ids(t)) == 4 }, 10*time.Second, 10*time.Millisecond)
	assert.Equal(t, []int{1, 2, 3, 4}, follow.ids(t))
}

func TestEventsThatAreKeptNoMoreAreNamed(t *testing.T) {
	m := newMachine(t, demo)
	m.run()
	for _, text := range []string{"one", "two"} {
		_, err := m.call("say", "demo", text)
		require.NoError(t, err)
	}
	m.write("state/adam/demo/core/expired", "2")

	follow := m.follow("--json")
	await(t, &follow.stderr, "they go on after 2")
	require.Eventually(t, func() bool { return len(follow.ids(t)) == 2 }, 10*time.Second, 10*time.Millisecond)
	assert.Equal(t, []int{3, 4}, follow.ids(t))
}

func TestHungCoreIsStartedAgainWithin30Seconds(t *testing.T) {
	if testing.Short() {
		t.Skip("waits out the real limit of 15 s")
	}
	m := newMachine(t, demo)
	m.timing = cli.DefaultTiming()
	m.run()
	hung := m.starts("core")[0].PID

	since := time.Now()
	require.NoError(t, syscall.Kill(hung, syscall.SIGSTOP))
	m.awaitStart("core", 2, 30*time.Second)

	assert.Less(t, time.Since(since), 30*time.Second)
	assert.GreaterOrEqual(t, time.Since(since), 10*time.Second, "a core is not ended before it hangs")
	assert.ErrorIs(t, syscall.Kill(hung, 0), syscall.ESRCH)
	_, err := m.call("status", "demo")
	require.NoError(t, err)
}

func TestProgramsThatDieOrHangAreStartedAgain(t *testing.T) {
	tests := []struct {
		name, program string
		signal        syscall.Signal
	}{
		{"the core dies", "core", syscall.SIGKILL},
		{"the core hangs", "core", syscall.SIGSTOP},
		{"the launcher dies", "launcher", syscall.SIGKILL},
		{"the launcher hangs", "launcher", syscall.SIGSTOP},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			m := newMachine(t, demo)
			body := m.run()
			require.Eventually(t, func() bool {
				shown, err := m.call("status", "demo")
				return err == nil && !strings.Contains(shown, "launcher does not answer")
			}, 10*time.Second, 10*time.Millisecond)

			require.NoError(t, syscall.Kill(m.starts(test.program)[0].PID, test.signal))

			m.awaitStart(test.program, 2, 10*time.Second)
			other := "core"
			if test.program == "core" {
				other = "launcher"
			}
			// Long enough for a second, wrong start to show.
			time.Sleep(3 * m.timing.Hang)
			assert.Len(t, m.starts(test.program), 2)
			assert.Len(t, m.starts(other), 1, "%s", &body.stderr)
			assert.Contains(t, body.stderr.String(), filepath.Join(m.body, "logs", test.program+".log"),
				"where to look for why it ended")
		})
	}
}

func TestLastLineOfAProgramThatEndsIsShown(t *testing.T) {
	m := newMachine(t, demo)
	m.write("state/adam/demo/launcher.fake", "broken")

	body := m.begin()

	await(t, &body.stderr, "the launcher ended (exit status 1: the machine lacks something); it is started again.")
}

func TestLineOfAnEarlierStartIsNotShownAsTheLast(t *testing.T) {
	m := newMachine(t, demo)
	m.write("state/adam/demo/logs/core.log", "why the core ended yesterday\n")
	body := m.run()

	require.NoError(t, syscall.Kill(m.starts("core")[0].PID, syscall.SIGKILL))

	await(t, &body.stderr, "the core ended (signal: killed); it is started again.")
}

func TestKeysGoToTheLauncherAsOpenFiles(t *testing.T) {
	const spec = `name: demo
plugins:
  - name: llm
    program: {path: ./brain}
    brain: {key: model}
  - name: desk
    program: {path: ./brain}
    connection:
      command_box:
        secrets:
          - {name: git, hosts: ["git.example.com:443"], placeholder: ADAM-PLACEHOLDER-GIT}
`
	m := newMachine(t, spec)
	m.write("brain", "program")
	model := m.write("model.key", "value-of-the-model-key")
	git := m.write("git.key", "value-of-the-git-secret")

	_, err := m.call("run", m.spec, "--key", "model="+model)
	require.ErrorContains(t, err, "--key git=<file>")
	_, err = m.call("run", m.spec, "--key", "model="+model, "--key", "git="+git, "--key", "other="+git)
	require.ErrorContains(t, err, "no such key or secret; it names git, model")

	m.run("--key", "model="+model, "--key", "git="+git)
	require.NoError(t, os.Remove(model), "the value is read once, so a new launcher needs no file")
	require.NoError(t, syscall.Kill(m.starts("launcher")[0].PID, syscall.SIGKILL))
	m.awaitStart("launcher", 2, 10*time.Second)

	want := map[string]string{"model": "value-of-the-model-key", "git": "value-of-the-git-secret"}
	for _, start := range m.starts("launcher") {
		assert.Equal(t, want, start.Keys)
	}
	for _, start := range slices.Concat(m.starts("launcher"), m.starts("core")) {
		given := strings.Join(slices.Concat(start.Args, start.Env), "\n")
		assert.NotContains(t, given, "value-of-the")
	}
}

func TestBodyFolderAndItsFilesAreThePersonsAlone(t *testing.T) {
	m := newMachine(t, demo)
	m.run()

	for path, want := range map[string]os.FileMode{
		filepath.Dir(m.body):          0o700,
		m.body:                        0o700,
		filepath.Join(m.body, "logs"): 0o700,
		filepath.Join(m.body, "logs", "core.log"):     0o600,
		filepath.Join(m.body, "cli.sock"):             0o600,
		filepath.Join(m.body, "logs", "launcher.log"): 0o600,
	} {
		info, err := os.Stat(path)
		require.NoError(t, err)
		assert.Equal(t, want, info.Mode().Perm(), path)
	}
	_, err := m.call("run", m.spec)
	require.ErrorContains(t, err, "demo runs already")
}

func TestLogThatPassesItsLimitIsMovedAside(t *testing.T) {
	m := newMachine(t, demo)
	m.timing.LogCheck = 20 * time.Millisecond
	m.timing.LogLimit = 100
	m.run()
	log := filepath.Join(m.body, "logs", "core.log")
	m.write("state/adam/demo/logs/core.log", strings.Repeat("x", 101))

	require.Eventually(t, func() bool {
		info, err := os.Stat(log)
		return err == nil && info.Size() == 0
	}, 10*time.Second, 10*time.Millisecond)
	before, err := os.ReadFile(log + ".1")
	require.NoError(t, err)
	assert.Len(t, before, 101)
}

func TestRefusalOfTheCoreEndsTheRun(t *testing.T) {
	m := newMachine(t, "name: demo\ninternet_limited: true\n")

	_, err := m.call("run", m.spec)

	require.ErrorContains(t, err, "internet_limited: refused by the stand-in")
	assert.NotContains(t, err.Error(), "\x1b")
	assert.ErrorIs(t, syscall.Kill(m.starts("core")[0].PID, 0), syscall.ESRCH)
}

func TestFolderThatHoldsTheBodiesIsNotGivenToABox(t *testing.T) {
	m := newMachine(t, "")
	require.NoError(t, os.Symlink(m.dir, filepath.Join(m.dir, "link")))
	for _, source := range []string{m.dir, "state", "state/adam/demo", "link"} {
		m.write("spec.yaml", "name: demo\nplugins:\n  - name: desk\n    box: {folders: [{source: '"+source+"', target: /work}]}\n")

		_, err := m.call("run", m.spec)

		require.ErrorContains(t, err, "the folders of the bodies are in", source)
	}
}

func TestTooLongBodyFolderIsRefused(t *testing.T) {
	m := newMachine(t, "name: "+strings.Repeat("n", 100)+"\n")

	_, err := m.call("run", m.spec)

	require.ErrorContains(t, err, "set XDG_STATE_HOME to a shorter folder")
}
