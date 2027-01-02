//go:build linux

// Package bot_test runs one whole bot: the command line, the launcher, the core, the brain, commands
// and files and one tool server's connection, each as the program that is built, with the spec of
// docs/example/one-bot.yaml. Only the model and the tool server are fakes.
package bot_test

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"fmt"
	"io/fs"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"go.yaml.in/yaml/v3"

	"github.com/garamsh/adam/tests/reach"
)

const (
	example = "../../docs/example/one-bot.yaml"
	key     = "made-up-model-key"
	// name is the body's in the example, and work the folder it gives, below the home folder.
	name = "demo"
	work = "work/demo"
	// within bounds each wait.
	within = 60 * time.Second
)

// programs is the folder with bin/adam and libexec/adam/, laid out as they are installed.
var programs string

func TestMain(m *testing.M) {
	os.Exit(runTests(m))
}

func runTests(m *testing.M) int {
	folder, err := os.MkdirTemp("", "adam-bot-")
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1
	}
	defer os.RemoveAll(folder)
	programs = folder
	if err := build(folder); err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1
	}
	code := m.Run()
	if err := reach.Remove(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		code = 1
	}
	// Said under `go test -v`, which `make test-bot` uses: a skip reads like a pass without it.
	fmt.Printf("tests/bot: %d of %d scenarios with the brain ran\n", scenariosRan.Load(), scenariosAsked.Load())
	return code
}

// How many scenarios were asked for, and how many were not skipped.
var scenariosAsked, scenariosRan atomic.Int32

// build builds the programs of a body into bin and libexec/adam below folder, and the fakes' program
// into folder. The body's sluice is not built here: it is the one that ADAM_SLUICE names, as for the
// tests of the launcher.
func build(folder string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Minute)
	defer cancel()
	run := func(program string, arguments ...string) error {
		command := exec.CommandContext(ctx, program, arguments...)
		command.Dir = "../.."
		if output, err := command.CombinedOutput(); err != nil {
			return fmt.Errorf("%s %s: %w\n%s", program, strings.Join(arguments, " "), err, output)
		}
		return nil
	}
	libexec := filepath.Join(folder, "libexec", "adam")
	if err := os.MkdirAll(libexec, 0o700); err != nil {
		return err
	}
	build := []string{"build", "--locked", "--bins"}
	for _, crate := range []string{"adam-cli", "adam-core-linux", "adam-launcher", "adam-pod", "adam-brain-llm", "adam-sandbox", "adam-tools", "adam-host", "adam-conformance-link"} {
		build = append(build, "-p", crate)
	}
	if err := run("cargo", build...); err != nil {
		return err
	}
	for _, made := range []string{filepath.Join(folder, "bin"), libexec} {
		if err := os.MkdirAll(made, 0o700); err != nil {
			return err
		}
	}
	target := os.Getenv("CARGO_TARGET_DIR")
	if target == "" {
		target = "target"
	}
	if !filepath.IsAbs(target) {
		target = filepath.Join("../..", target)
	}
	sluice := os.Getenv("ADAM_SLUICE")
	if sluice == "" {
		return errors.New("ADAM_SLUICE is the path of a sluice; `make fetch-sluice` brings one to target/sluice/sluice")
	}
	built := func(program string) string { return filepath.Join(target, "debug", program) }
	for from, to := range map[string]string{
		built("adam"):                  filepath.Join(folder, "bin", "adam"),
		built("adam-core-linux"):       filepath.Join(libexec, "adam-core"),
		built("adam-launcher"):         filepath.Join(libexec, "adam-launcher"),
		built("adam-wrapper"):          filepath.Join(libexec, "adam-wrapper"),
		built("adam-brain-llm"):        filepath.Join(libexec, "adam-brain-llm"),
		built("adam-sandbox"):          filepath.Join(libexec, "adam-sandbox"),
		built("adam-tools"):            filepath.Join(libexec, "adam-tools"),
		built("adam-host"):             filepath.Join(libexec, "adam-host"),
		built("adam-conformance-link"): filepath.Join(folder, "adam-conformance-link"),
		sluice:                         filepath.Join(libexec, "sluice"),
	} {
		content, err := os.ReadFile(from)
		if err != nil {
			return err
		}
		if err := os.WriteFile(to, content, 0o700); err != nil {
			return err
		}
	}
	return nil
}

// bot is one body with the fakes it asks. Its home folder is the test's.
type bot struct {
	t    *testing.T
	home string
	spec string
	// calls counts the calls of the tool server's one tool.
	calls *atomic.Int32
	// refusals are what the model's API answers next, one request each.
	refusals chan refusal
	asked    asked
	run      *exec.Cmd
	// ended is closed when run has ended.
	ended chan struct{}
}

// newBot writes the example with the addresses of the fakes in place of the model's and the tool
// server's. change may alter it further.
func newBot(t *testing.T, change func(spec map[string]any)) *bot {
	t.Helper()
	// Short, for the paths of the sockets.
	home, err := os.MkdirTemp("", "bot-")
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, os.RemoveAll(home)) })
	require.NoError(t, os.MkdirAll(filepath.Join(home, work), 0o700))
	b := &bot{t: t, home: home, spec: filepath.Join(home, "one-bot.yaml"), calls: &atomic.Int32{}, refusals: make(chan refusal, 1)}

	// Where no box can reach the fakes, names that lead nowhere stand for them: a start needs none.
	at := addresses{model: "model.invalid:443", tools: "tools.invalid:443"}
	if os.Getenv(reach.Authority) != "" {
		at = openFakes(t, b.asked.of(refusing(fakeModel(t), b.refusals)), toolServer(t, b.calls))
	}
	text, err := os.ReadFile(example)
	require.NoError(t, err)
	spec := map[string]any{}
	require.NoError(t, yaml.Unmarshal(text, &spec))
	llm, web := plugin(t, spec, "llm"), plugin(t, spec, "web")
	llm["box"] = map[string]any{"hosts": []any{at.model}, "private_hosts": []any{at.model}}
	settings, _ := llm["settings"].(map[string]any)
	require.NotNil(t, settings, "the example gives the brain settings")
	settings["base_url"] = "https://" + at.model
	web["box"] = map[string]any{"hosts": []any{at.tools}, "private_hosts": []any{at.tools}}
	web["settings"] = map[string]any{"url": "https://" + at.tools + "/mcp"}
	if change != nil {
		change(spec)
	}
	text, err = yaml.Marshal(spec)
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(b.spec, text, 0o600))
	require.NoError(t, os.WriteFile(filepath.Join(home, "key"), []byte(key), 0o600))
	return b
}

func plugin(t *testing.T, spec map[string]any, name string) map[string]any {
	t.Helper()
	plugins, _ := spec["plugins"].([]any)
	for _, item := range plugins {
		if p, _ := item.(map[string]any); p["name"] == name {
			return p
		}
	}
	require.FailNow(t, "the example has no plugin "+name)
	return nil
}

// fakeModel starts the fake model and returns its `127.0.0.1:<port>`.
func fakeModel(t *testing.T) string {
	t.Helper()
	command := exec.Command(filepath.Join(programs, "adam-conformance-link"), "fake", "model", "--model-key", key)
	command.Stderr = os.Stderr
	output, err := command.StdoutPipe()
	require.NoError(t, err)
	require.NoError(t, command.Start())
	t.Cleanup(func() {
		_ = command.Process.Kill()
		_ = command.Wait()
	})
	address, err := bufio.NewReader(output).ReadString('\n')
	require.NoError(t, err)
	return strings.TrimSpace(address)
}

// toolServer is a tool server with one tool, `count`, at any path.
func toolServer(t *testing.T, calls *atomic.Int32) http.Handler {
	t.Helper()
	server := mcp.NewServer(&mcp.Implementation{Name: "fake", Version: "1"}, nil)
	server.AddTool(&mcp.Tool{Name: "count", InputSchema: map[string]any{"type": "object"}},
		func(context.Context, *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
			return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: fmt.Sprint(calls.Add(1))}}}, nil
		})
	return mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return server }, nil)
}

func (b *bot) command(ctx context.Context, arguments ...string) *exec.Cmd {
	command := exec.CommandContext(ctx, filepath.Join(programs, "bin", "adam"), arguments...)
	command.Env = append(os.Environ(), "HOME="+b.home, "XDG_STATE_HOME="+filepath.Join(b.home, "state"))
	return command
}

// folder is the body's.
func (b *bot) folder() string { return filepath.Join(b.home, "state", "adam", name) }

// start runs `adam run` until the test ends or stop ends it.
func (b *bot) start() {
	b.t.Helper()
	run := b.command(context.Background(), "run", b.spec, "--key", "model="+filepath.Join(b.home, "key"))
	said := &bytes.Buffer{}
	run.Stdout, run.Stderr = said, said
	require.NoError(b.t, run.Start())
	ended := make(chan struct{})
	var failed error
	go func() {
		failed = run.Wait()
		close(ended)
	}()
	b.run, b.ended = run, ended
	b.t.Cleanup(func() {
		select {
		case <-ended:
		default:
			require.NoError(b.t, run.Process.Signal(syscall.SIGTERM))
		}
		select {
		case <-ended:
			assert.NoError(b.t, failed, "adam run")
		case <-time.After(within):
			_ = run.Process.Kill()
			<-ended
			b.t.Error("adam run did not end on SIGTERM")
		}
		if b.t.Failed() {
			b.t.Logf("adam run:\n%s%s", said, b.logs())
		}
	})
	b.wait("the launcher listens", func() bool {
		_, err := os.Stat(filepath.Join(b.folder(), "launcher.sock"))
		return err == nil
	})
}

// stop ends the body with `adam stop` and waits for its `adam run` to end.
func (b *bot) stop() {
	b.t.Helper()
	b.adam("stop", name)
	select {
	case <-b.ended:
	case <-time.After(within):
		require.FailNow(b.t, "adam run did not end on adam stop")
	}
}

func (b *bot) log(part string) string {
	text, err := os.ReadFile(filepath.Join(b.folder(), "logs", part+".log"))
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err.Error()
	}
	return string(text)
}

// logs returns every log of the body, each under its name.
func (b *bot) logs() string {
	entries, err := os.ReadDir(filepath.Join(b.folder(), "logs"))
	if err != nil {
		return "\n" + err.Error()
	}
	var all strings.Builder
	for _, entry := range entries {
		part := strings.TrimSuffix(entry.Name(), ".log")
		fmt.Fprintf(&all, "\n%s:\n%s", part, b.log(part))
	}
	return all.String()
}

func (b *bot) wait(what string, done func() bool) {
	b.t.Helper()
	for end := time.Now().Add(within); !done(); time.Sleep(20 * time.Millisecond) {
		require.True(b.t, time.Now().Before(end), "not within %s: %s", within, what)
	}
}

// adam runs one command of the command line on the running body and returns what it printed.
func (b *bot) adam(arguments ...string) string {
	b.t.Helper()
	ctx, cancel := context.WithTimeout(b.t.Context(), within)
	defer cancel()
	output, err := b.command(ctx, arguments...).CombinedOutput()
	require.NoError(b.t, err, "adam %s: %s", strings.Join(arguments, " "), output)
	return string(output)
}

// holding returns the files of the body's folder that hold a word.
func (b *bot) holding(word string) []string {
	b.t.Helper()
	var found []string
	err := filepath.WalkDir(b.folder(), func(path string, entry fs.DirEntry, err error) error {
		if err != nil || !entry.Type().IsRegular() {
			return err
		}
		content, err := os.ReadFile(path)
		if bytes.Contains(content, []byte(word)) {
			found = append(found, path)
		}
		return err
	})
	require.NoError(b.t, err)
	return found
}

// file reads a file of the work folder. A missing one is empty.
func (b *bot) file(path string) string {
	b.t.Helper()
	content, err := os.ReadFile(filepath.Join(b.home, work, path))
	if !errors.Is(err, fs.ErrNotExist) {
		require.NoError(b.t, err)
	}
	return string(content)
}
