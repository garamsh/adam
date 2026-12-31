//go:build linux && guide

package guide_test

import (
	"fmt"
	"os"
	"os/exec"
	"regexp"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
)

// within bounds each wait. An install and the first build of the example are the longest.
const within = 5 * time.Minute

// prompt is what the shell shows when a command has ended, with the command's exit status.
var prompt = regexp.MustCompile(`<ended ([0-9]+)>\r?\n`)

// terminal is a shell that a person types into.
type terminal struct {
	t    *testing.T
	name string
	keys *os.File

	mu    sync.Mutex
	shown strings.Builder
	// from is how much of shown was there when the last line was typed.
	from int
}

// openTerminal starts a shell on a terminal of its own in folder.
func openTerminal(t *testing.T, name, folder string, environment []string) *terminal {
	t.Helper()
	keys, err := os.OpenFile("/dev/ptmx", os.O_RDWR|syscall.O_NOCTTY, 0)
	require.NoError(t, err)
	// keys.Fd would make the reads of keys block, so that closing it does not end them.
	raw, err := keys.SyscallConn()
	require.NoError(t, err)
	var number int
	var failed error
	require.NoError(t, raw.Control(func(fd uintptr) {
		if failed = unix.IoctlSetPointerInt(int(fd), unix.TIOCSPTLCK, 0); failed == nil {
			number, failed = unix.IoctlGetInt(int(fd), unix.TIOCGPTN)
		}
	}))
	require.NoError(t, failed)
	screen, err := os.OpenFile(fmt.Sprintf("/dev/pts/%d", number), os.O_RDWR|syscall.O_NOCTTY, 0)
	require.NoError(t, err)
	shell := exec.Command("/bin/bash", "--noprofile", "--norc", "--noediting", "-i")
	shell.Dir = folder
	shell.Env = append(environment, "PS1=", "PS2=", `PROMPT_COMMAND=printf '<ended %d>\n' "$?"`)
	shell.Stdin, shell.Stdout, shell.Stderr = screen, screen, screen
	shell.SysProcAttr = &syscall.SysProcAttr{Setsid: true, Setctty: true}
	require.NoError(t, shell.Start())
	require.NoError(t, screen.Close())

	terminal := &terminal{t: t, name: name, keys: keys}
	read := make(chan struct{})
	go func() {
		defer close(read)
		buffer := make([]byte, 4096)
		for {
			// The end of the last program on the terminal ends the read with EIO.
			n, err := keys.Read(buffer)
			terminal.mu.Lock()
			terminal.shown.Write(buffer[:n])
			terminal.mu.Unlock()
			if err != nil {
				return
			}
		}
	}()
	t.Cleanup(func() {
		// Closing the terminal's window hangs up on all that runs in it.
		_ = syscall.Kill(-shell.Process.Pid, syscall.SIGHUP)
		_ = shell.Process.Kill()
		_ = shell.Wait()
		_ = keys.Close()
		<-read
		if t.Failed() {
			t.Logf("the %s terminal:\n%s", name, terminal.screen())
		}
	})
	terminal.ended("the shell")
	return terminal
}

// screen is all that the terminal has shown.
func (s *terminal) screen() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.shown.String()
}

// since is what it has shown since the last line was typed.
func (s *terminal) since() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.shown.String()[s.from:]
}

// typed types a line and does not wait for what it does.
func (s *terminal) typed(line string) {
	s.t.Helper()
	s.t.Logf("%s$ %s", s.name, line)
	s.mu.Lock()
	s.from = s.shown.Len()
	s.mu.Unlock()
	s.press(line + "\n")
}

func (s *terminal) press(keys string) {
	s.t.Helper()
	_, err := s.keys.WriteString(keys)
	require.NoError(s.t, err)
}

// ended waits for the end of the last line and returns its exit status.
func (s *terminal) ended(what string) string {
	s.t.Helper()
	var found []string
	s.wait("the end of "+what, func() bool {
		found = prompt.FindStringSubmatch(s.since())
		return found != nil
	})
	return found[1]
}

// does types a line that has to end well.
func (s *terminal) does(line string) {
	s.t.Helper()
	s.typed(line)
	require.Equal(s.t, "0", s.ended(line), "the exit status of %s", line)
}

// shows waits until the last line has shown the text.
func (s *terminal) shows(text string) {
	s.t.Helper()
	s.wait(fmt.Sprintf("%q", text), func() bool { return strings.Contains(s.since(), text) })
}

func (s *terminal) wait(what string, done func() bool) {
	s.t.Helper()
	require.Eventually(s.t, done, within, 50*time.Millisecond, "not in the %s terminal: %s", s.name, what)
}
