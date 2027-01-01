package cli_test

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/cli"
)

func TestBodyFolderWithoutAStateHomeIsInTheHome(t *testing.T) {
	for name, stateHome := range map[string]string{"not set": "", "a relative path": "state"} {
		t.Run(name, func(t *testing.T) {
			m := newMachine(t, demo)
			m.stateHome = stateHome
			m.body = filepath.Join(m.dir, "home", ".local", "state", "adam", "demo")
			t.Chdir(m.dir)

			m.run()

			assert.DirExists(t, m.body)
			assert.Len(t, m.starts("core"), 1)
		})
	}
}

func TestVersionIsThatOfTheRelease(t *testing.T) {
	m := newMachine(t, demo)
	for _, command := range []string{"version", "--version"} {
		out, err := m.call(command)
		require.NoError(t, err)
		assert.Equal(t, "adam v0.1.0-dev.1\n", out)
	}
	_, err := m.call("version", "demo")
	assert.Error(t, err)
}

func TestSayWhoseAnswerIsLostIsOneInput(t *testing.T) {
	m := newMachine(t, demo)
	m.run()
	m.write("state/adam/demo/core/lose-say", "")

	shown, err := m.call("say", "demo", "once")
	require.NoError(t, err)
	assert.Contains(t, shown, "taken as input 1")

	shown, err = m.call("say", "demo", "twice")
	require.NoError(t, err)
	assert.Contains(t, shown, "taken as input 2")
}

// startingBody is a body whose core answers and has no spec, until core/late is removed.
func startingBody(t *testing.T) *machine {
	t.Helper()
	m := newMachine(t, demo)
	m.write("state/adam/demo/core/late", "")
	m.begin()
	require.Eventually(t, func() bool {
		shown, err := m.call("status", "demo")
		return err == nil && strings.Contains(shown, "spec revision 0")
	}, 30*time.Second, 20*time.Millisecond, "the core does not answer")
	return m
}

func TestSayToABodyThatIsStartingWaitsAndIsOneInput(t *testing.T) {
	m := startingBody(t)
	shown, err := m.call("status", "demo")
	require.NoError(t, err)
	assert.Contains(t, shown, "starting: it has no spec yet")
	assert.NotContains(t, shown, "idle")

	said := make(chan string, 1)
	go func() {
		shown, err := m.call("say", "demo", "early")
		assert.NoError(t, err)
		said <- shown
	}()
	select {
	case shown := <-said:
		t.Fatalf("say did not wait: %q", shown)
	case <-time.After(500 * time.Millisecond):
	}
	require.NoError(t, os.Remove(filepath.Join(m.body, "core", "late")))

	assert.Contains(t, <-said, "taken as input 1")
	shown, err = m.call("say", "demo", "later")
	require.NoError(t, err)
	assert.Contains(t, shown, "taken as input 2")
}

func TestSayToABodyThatGetsNoSpecGivesUpAndSaysWhy(t *testing.T) {
	m := startingBody(t)
	m.timing.CallWait = time.Second

	_, err := m.call("say", "demo", "early")

	assert.ErrorContains(t, err, "gave up on the core after 1s: the body is starting: it has no spec yet")
}

func TestStopEndsTheCoreBeforeTheLauncher(t *testing.T) {
	m := newMachine(t, demo)
	first := m.run()

	_, err := m.call("stop", "demo")
	require.NoError(t, err)
	require.NoError(t, <-first.done)

	order, err := os.ReadFile(filepath.Join(m.body, "ended"))
	require.NoError(t, err)
	assert.Equal(t, "core\nlauncher\n", string(order))
}

func TestNeitherProgramCanLeaveACoreDump(t *testing.T) {
	// Raised, where this process may, so that only the command line can have brought it to 0.
	var limit syscall.Rlimit
	require.NoError(t, syscall.Getrlimit(syscall.RLIMIT_CORE, &limit))
	limit.Cur = limit.Max
	require.NoError(t, syscall.Setrlimit(syscall.RLIMIT_CORE, &limit))
	m := newMachine(t, demo)

	m.run()

	for _, program := range []string{"core", "launcher"} {
		assert.Zero(t, m.starts(program)[0].CoreLimit, "the %s", program)
	}
}

func TestControlCharactersDoNotReachTheTerminal(t *testing.T) {
	m := newMachine(t, demo)
	m.run()
	// A no-break space, an ideographic space and a joiner are text and stay.
	const text = "a\u00a0b\u3000c\u200dd"
	_, err := m.call("say", "demo", "\x1b[2J\u009b"+text)
	require.NoError(t, err)

	shown := m.follow()
	await(t, &shown.stdout, "said: echo: ")
	await(t, &shown.stdout, text)
	assert.NotContains(t, shown.stdout.String(), "\x1b")
	assert.NotContains(t, shown.stdout.String(), "\u009b")

	asJSON := m.follow("--after", "1", "--json")
	await(t, &asJSON.stdout, `\u009b`)
	assert.NotContains(t, asJSON.stdout.String(), "\u009b")

	for range 2 {
		_, err = m.call("halt", "demo", "--reason", "\x1b]0;x\x07"+text)
		require.NoError(t, err)
	}
	status, err := m.call("status", "demo")
	require.NoError(t, err)
	_, older := m.call("resume", "demo", "1")
	require.Error(t, older)
	for _, out := range []string{status, older.Error()} {
		assert.Contains(t, out, text)
		assert.NotContains(t, out, "\x1b")
		assert.NotContains(t, out, "\x07")
	}

	m.write("state/adam/demo/core/again", "\x1b[2Jnew")
	over, err := m.call("resume", "demo", "2")
	require.NoError(t, err)
	assert.Contains(t, over, "is halted since")
	assert.NotContains(t, over, "\x1b")
}

func TestForgetWhoseAnswerIsLostIsOneAndNamesWhatIsLeft(t *testing.T) {
	m := newMachine(t, demo)
	m.run()
	_, err := m.call("say", "demo", "one")
	require.NoError(t, err)
	m.write("state/adam/demo/core/lose-forget", "")
	m.write("state/adam/demo/core/left", "desk\x1b")

	shown, err := m.call("forget", "demo", "--brain", "llm")

	require.NoError(t, err)
	assert.Equal(t, "demo has forgotten the conversation\n"+
		"desk\ufffd still keeps what its commands printed, and deletes it once it answers\n", shown)
	follow := m.follow()
	await(t, &follow.stdout, "the conversation of llm is forgotten")
	assert.NotContains(t, follow.stdout.String(), "one")
	assert.Equal(t, 1, strings.Count(follow.stdout.String(), "the conversation of llm"))

	_, err = m.call("forget", "demo", "--brain", "none")
	require.ErrorContains(t, err, "the body has no such brain")
	_, err = m.call("forget")
	require.ErrorContains(t, err, "wrong arguments")
}

func TestForgetWaitsForTheUnitsInOneCall(t *testing.T) {
	m := newMachine(t, demo)
	m.run()
	m.write("state/adam/demo/core/slow", "")

	shown, err := m.call("forget", "demo")

	require.NoError(t, err)
	assert.Equal(t, "demo has forgotten the conversation\n", shown)
}

func TestEventThatIsSentTwiceIsShownOnce(t *testing.T) {
	m := newMachine(t, demo)
	m.run()
	m.write("state/adam/demo/core/twice", "")
	_, err := m.call("say", "demo", "one")
	require.NoError(t, err)

	follow := m.follow("--json")
	await(t, &follow.stdout, "echo: one")
	_, err = m.call("say", "demo", "two")
	require.NoError(t, err)
	await(t, &follow.stdout, "echo: two")

	assert.Equal(t, []int{1, 2, 3, 4}, follow.ids(t))
}

func TestEventsGoOnWhenThePlaceCannotBeKept(t *testing.T) {
	m := newMachine(t, demo)
	m.run()
	// A folder where the new place is written keeps it from being written.
	require.NoError(t, os.Mkdir(filepath.Join(m.body, "cli", "cursor.new"), 0o700))
	_, err := m.call("say", "demo", "one")
	require.NoError(t, err)

	follow := m.follow("--json")
	require.Eventually(t, func() bool { return len(follow.ids(t)) == 2 }, 10*time.Second, 10*time.Millisecond)
	_, err = m.call("say", "demo", "two")
	require.NoError(t, err)

	require.Eventually(t, func() bool { return len(follow.ids(t)) == 4 }, 10*time.Second, 10*time.Millisecond)
	assert.Equal(t, 1, strings.Count(follow.stderr.String(), "keep the place"), "said once")
}

func TestReasonForNotTakingTheSpecIsSaidOnce(t *testing.T) {
	m := newMachine(t, demo)
	m.write("state/adam/demo/core/full", "")

	body := m.run()

	assert.Equal(t, 1, strings.Count(body.stderr.String(), "no room for the spec"), "%s", &body.stderr)
	assert.NotContains(t, body.stderr.String(), "\x1b")
}

func TestProgramNamedWithoutAFolderIsTheOneHere(t *testing.T) {
	m := newMachine(t, demo)
	t.Chdir(filepath.Join(m.dir, "libexec", "adam"))

	m.run("--core", "adam-core", "--launcher", "adam-launcher")

	assert.Len(t, m.starts("core"), 1)
}

func TestLauncherIsToldOfTheBubblewrapThatCameWithAdamOrThatIsNamed(t *testing.T) {
	for _, c := range []struct {
		name     string
		packaged bool
		flags    []string
		want     string
	}{
		{name: "neither"},
		{name: "came with adam", packaged: true, want: "libexec/adam/bwrap"},
		{name: "named", packaged: true, flags: []string{"--bwrap", "other"}, want: "other"},
	} {
		t.Run(c.name, func(t *testing.T) {
			m := newMachine(t, demo)
			t.Chdir(m.dir)
			m.write("other", "program")
			if c.packaged {
				m.write("libexec/adam/bwrap", "program")
			}

			m.run(c.flags...)

			args := m.starts("launcher")[0].Args
			at := slices.Index(args, "--bwrap")
			if c.want == "" {
				assert.Equal(t, -1, at, "%v", args)
				return
			}
			require.NotEqual(t, -1, at, "%v", args)
			assert.True(t, filepath.IsAbs(args[at+1]), args[at+1])
			assert.Equal(t, filepath.Join(m.dir, c.want), args[at+1])
		})
	}
}

func TestBubblewrapThatCameWithAdamAndIsNotThatOfTheSystemIsWarnedOf(t *testing.T) {
	for name, c := range map[string]struct {
		system string
		flags  []string
		warned bool
	}{
		"the same":            {system: "program"},
		"another":             {system: "updated", warned: true},
		"none in the system":  {warned: true},
		"another, not in use": {system: "updated", flags: []string{"--bwrap", "other"}},
	} {
		t.Run(name, func(t *testing.T) {
			m := newMachine(t, demo)
			t.Chdir(m.dir)
			m.write("other", "program")
			m.write("libexec/adam/bwrap", "program")
			if c.system != "" {
				m.write("system/bwrap", c.system)
			}

			body := m.run(c.flags...)

			assert.Equal(t, c.warned, strings.Contains(body.stderr.String(), "may lack a security update"), "%s", &body.stderr)
		})
	}
}

func TestBubblewrapThatIsNamedAndNotThereIsSaidAtOnce(t *testing.T) {
	m := newMachine(t, demo)

	_, err := m.call("run", m.spec, "--bwrap", filepath.Join(m.dir, "missing"))

	require.ErrorContains(t, err, "a program of adam is missing")
}

func TestKeyThatIsGivenAsItsFileOrItsNameIsNotShown(t *testing.T) {
	const spec = "name: demo\nplugins:\n  - name: llm\n    program: {path: ./brain}\n    brain: {key: model}\n"
	m := newMachine(t, spec)
	m.write("brain", "program")

	for _, given := range []string{"sk-SECRET", "model=sk-SECRET", "sk-SECRET=", "sk-SECRET=x"} {
		shown, err := m.call("run", m.spec, "--key", given)

		require.Error(t, err, given)
		assert.NotContains(t, shown+err.Error(), "SECRET", given)
	}
}

func TestLogLimitIs16MiBLookedAtEvery5Seconds(t *testing.T) {
	// docs/architecture/plugins.md, "Logs".
	assert.Equal(t, int64(16*1024*1024), cli.DefaultTiming().LogLimit)
	assert.Equal(t, 5*time.Second, cli.DefaultTiming().LogCheck)
}
