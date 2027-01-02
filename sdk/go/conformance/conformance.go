//go:build unix

// Package conformance runs the suites and the fakes of crates/adam-conformance from Go tests. The README
// there says what each suite and each fake is.
package conformance

import (
	"bytes"
	"errors"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

// Variable names the environment variable with the path of the program. Without it the program is taken
// from the target folder of this repository, where `make build-conformance` puts it.
const Variable = "ADAM_CONFORMANCE"

// startWithin is how long a fake has until it listens.
const startWithin = 10 * time.Second

// Program returns the path of the adam-conformance program. The test fails when it is not built: a suite
// that is left out has shown nothing.
func Program(t testing.TB) string {
	t.Helper()
	path := os.Getenv(Variable)
	if path == "" {
		target := os.Getenv("CARGO_TARGET_DIR")
		if target == "" {
			target = filepath.Join(moduleRoot(t), "target")
		}
		path = filepath.Join(target, "debug", "adam-conformance")
	}
	if _, err := os.Stat(path); err != nil {
		t.Fatalf("the program of the suites is missing, build it with `make build-conformance` or name it in %s: %v", Variable, err)
	}
	return path
}

func moduleRoot(t testing.TB) string {
	t.Helper()
	folder, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	for {
		if _, err := os.Stat(filepath.Join(folder, "go.mod")); err == nil {
			return folder
		}
		parent := filepath.Dir(folder)
		if parent == folder {
			t.Fatalf("no go.mod above the test: name the program in %s", Variable)
		}
		folder = parent
	}
}

// Subject is the program under test.
type Subject struct {
	// Program is its path. Empty: the test binary itself, whose TestMain then acts as the program.
	Program string
	// Arguments are given to it.
	Arguments []string
	// Settings go into the plugin's settings. `{folder}` stands for the folder of the check, and `{model}`
	// for the URL of the fake model of the suite `brain`.
	Settings map[string]string
	// CommandBox gives the folder of the check as a command box, for a connection that opens boxes at the
	// launcher.
	CommandBox bool
	// FolderShell is a program that runs a shell where the folder of the check is, for the suites `command`
	// and `files` when that is not this machine.
	FolderShell string
	// Model is the one model of the suite `brain`, as `<provider>/<name>`. Empty: the suite's own.
	Model string
	// ModelKey is the key that the suite `brain` gives for it, never a real one. Empty: the suite's own.
	ModelKey string
	// Call is a call that a server of the suite `tools` answers, as `<tool> <JSON object>`. Empty: it has
	// the tools of the fake one.
	Call string
	// Only runs the checks with these words in their name.
	Only string
}

// Run runs a suite, `brain`, `command`, `core`, `files`, `launcher`, `microphone`, `speaker` or `tools`,
// with one subtest for each check.
func Run(t *testing.T, suite string, subject Subject) {
	t.Helper()
	arguments := []string{"suite", suite, "--only", subject.Only}
	for name, value := range subject.Settings {
		arguments = append(arguments, "--setting", name+"="+value)
	}
	if subject.CommandBox {
		arguments = append(arguments, "--command-box", "yes")
	}
	if subject.FolderShell != "" {
		arguments = append(arguments, "--folder-shell", subject.FolderShell)
	}
	if subject.Model != "" {
		arguments = append(arguments, "--model", subject.Model)
	}
	if subject.ModelKey != "" {
		arguments = append(arguments, "--model-key", subject.ModelKey)
	}
	if subject.Call != "" {
		arguments = append(arguments, "--call", subject.Call)
	}
	program := subject.Program
	if program == "" {
		program = this(t)
	}
	arguments = append(arguments, "--", program)
	command := exec.CommandContext(t.Context(), Program(t), append(arguments, subject.Arguments...)...)
	var stderr bytes.Buffer
	command.Stderr = &stderr
	output, err := command.Output()
	checks := parse(string(output))
	for _, check := range checks {
		t.Run(check.name, func(t *testing.T) {
			if check.skipped {
				t.Skip("the suite has no way to test it on this program")
			}
			if check.failed {
				t.Error(check.problem)
			}
		})
	}
	failed := slices.ContainsFunc(checks, func(c check) bool { return c.failed })
	if len(checks) == 0 || (err != nil) != failed {
		t.Errorf("the suite %s ended with %v after %d check(s): %s", suite, err, len(checks), stderr.String())
	}
}

type check struct {
	name            string
	failed, skipped bool
	problem         string
}

// parse reads the lines `ok      <name>`, `skipped <name>` and `FAILED  <name>`. The lines below a failed
// check are its problem.
func parse(output string) []check {
	var checks []check
	for line := range strings.Lines(output) {
		if name, ok := strings.CutPrefix(line, "ok      "); ok {
			checks = append(checks, check{name: strings.TrimSpace(name)})
		} else if name, ok := strings.CutPrefix(line, "skipped "); ok {
			checks = append(checks, check{name: strings.TrimSpace(name), skipped: true})
		} else if name, ok := strings.CutPrefix(line, "FAILED  "); ok {
			checks = append(checks, check{name: strings.TrimSpace(name), failed: true})
		} else if last := len(checks) - 1; last >= 0 && checks[last].failed {
			checks[last].problem += line
		}
	}
	return checks
}

func this(t testing.TB) string {
	t.Helper()
	path, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	return path
}

// StartFake starts `body`, `core` or `launcher` on the folder of a body and waits until it listens there, a
// body and a core on body.sock and a launcher on launcher.sock. It is killed when the test ends.
func StartFake(t testing.TB, part, folder string, arguments ...string) {
	t.Helper()
	command := exec.Command(Program(t), append([]string{"fake", part, "--dir", folder}, arguments...)...)
	var stderr bytes.Buffer
	command.Stderr = &stderr
	if err := command.Start(); err != nil {
		t.Fatal(err)
	}
	ended := make(chan struct{})
	go func() {
		_ = command.Wait()
		close(ended)
	}()
	t.Cleanup(func() {
		if err := command.Process.Kill(); err != nil && !errors.Is(err, os.ErrProcessDone) {
			t.Errorf("end the fake %s: %v", part, err)
		}
		<-ended
	})
	socket := filepath.Join(folder, "body.sock")
	if part == "launcher" {
		socket = filepath.Join(folder, "launcher.sock")
	}
	for until := time.Now().Add(startWithin); ; time.Sleep(5 * time.Millisecond) {
		conn, err := net.Dial("unix", socket)
		if err == nil {
			_ = conn.Close()
			return
		}
		select {
		case <-ended:
			t.Fatalf("the fake %s ended: %s", part, stderr.String())
		default:
		}
		if time.Now().After(until) {
			t.Fatalf("the fake %s does not listen: %v", part, err)
		}
	}
}
