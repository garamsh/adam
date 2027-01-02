package cli_test

// What is left when the command line dies without ending the two programs.

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

// runAndKill runs the body by a command line in a process of its own, and kills that process without
// warning. What is still there at the end of the test is killed.
func (m *machine) runAndKill() {
	m.t.Helper()
	test, err := os.Executable()
	require.NoError(m.t, err)
	adam := filepath.Join(m.dir, "bin", "adam")
	require.NoError(m.t, os.MkdirAll(filepath.Dir(adam), 0o700))
	require.NoError(m.t, os.Symlink(test, adam))
	var stderr output
	cmd := exec.Command(adam, "run", m.spec)
	cmd.Env = append(os.Environ(), "HOME="+filepath.Join(m.dir, "home"), "XDG_STATE_HOME="+m.stateHome)
	cmd.Stderr = &stderr
	require.NoError(m.t, cmd.Start())
	m.t.Cleanup(func() {
		_ = cmd.Process.Kill()
		for _, program := range []string{"core", "launcher"} {
			for _, start := range m.starts(program) {
				_ = syscall.Kill(start.PID, syscall.SIGKILL)
			}
		}
	})
	require.Eventually(m.t, func() bool { return strings.Contains(stderr.String(), "runs with revision") },
		30*time.Second, 10*time.Millisecond, "the body did not start: %s", &stderr)
	m.awaitBothStarts()
	require.NoError(m.t, cmd.Process.Kill())
	_ = cmd.Wait()
}

// killOf is the command that ends the program, as an error names it.
func (m *machine) killOf(program string) string {
	return fmt.Sprintf("with `kill %d`", m.starts(program)[0].PID)
}

func (m *machine) awaitEnd(program string) {
	m.t.Helper()
	pid := m.starts(program)[0].PID
	require.Eventually(m.t, func() bool { return syscall.Kill(pid, 0) != nil }, 10*time.Second, 10*time.Millisecond,
		"the %s outlived the command line", program)
}

func TestProgramsEndWhenTheCommandLineIsKilled(t *testing.T) {
	m := newMachine(t, demo)
	// Neither ends on SIGTERM, so only the pipe can end them.
	for _, program := range []string{"core", "launcher"} {
		m.write("state/adam/demo/"+program+".fake", "deaf")
	}

	m.runAndKill()

	m.awaitEnd("core")
	m.awaitEnd("launcher")
}

func TestCoreThatOutlivesTheCommandLineIsReached(t *testing.T) {
	m := newMachine(t, demo)
	m.write("state/adam/demo/core.fake", "deaf blind")
	m.runAndKill()
	m.awaitEnd("launcher")

	shown, err := m.call("status", "demo")
	require.NoError(t, err)
	assert.Contains(t, shown, "demo: not halted")
	shown, err = m.call("say", "demo", "one")
	require.NoError(t, err)
	assert.Contains(t, shown, "taken as input 1")
	shown, err = m.call("halt", "demo")
	require.NoError(t, err)
	assert.Contains(t, shown, "halt 1")
	shown, err = m.call("resume", "demo", "1")
	require.NoError(t, err)
	assert.Contains(t, shown, "demo goes on")

	_, err = m.call("events", "demo")
	require.ErrorContains(t, err, "its core still answers")
	_, err = m.call("stop", "demo")
	require.ErrorContains(t, err, "a program still answers on "+filepath.Join(m.body, "body.sock"))
	assert.ErrorContains(t, err, m.killOf("core"))
	_, err = m.call("run", m.spec)
	require.ErrorContains(t, err, "a program still answers on "+filepath.Join(m.body, "body.sock"))
	assert.ErrorContains(t, err, m.killOf("core"))
	assert.Len(t, m.starts("core"), 1)
	assert.Len(t, m.starts("launcher"), 1)
}

func TestLauncherThatOutlivesTheCommandLineKeepsASecondOneOff(t *testing.T) {
	m := newMachine(t, demo)
	m.write("state/adam/demo/launcher.fake", "deaf blind")
	m.runAndKill()
	m.awaitEnd("core")

	_, err := m.call("run", m.spec)

	require.ErrorContains(t, err, "a program still answers on "+filepath.Join(m.body, "launcher.sock"))
	assert.ErrorContains(t, err, m.killOf("launcher"))
	assert.Len(t, m.starts("launcher"), 1)
	_, err = m.call("status", "demo")
	require.ErrorContains(t, err, "demo does not run")
}
