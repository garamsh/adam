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
	"net/http/httptest"
	"net/url"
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
	return m.Run()
}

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
	if err := run("go", "build", "-o", filepath.Join(folder, "bin", "adam"), "./cmd/adam"); err != nil {
		return err
	}
	if err := run("go", "build", "-o", libexec+"/", "./cmd/adam-launcher", "./cmd/adam-brain-llm", "./cmd/adam-sandbox", "./cmd/adam-tools"); err != nil {
		return err
	}
	if err := run("cargo", "build", "--locked", "-p", "adam-core", "-p", "adam-conformance"); err != nil {
		return err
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
	for from, to := range map[string]string{
		filepath.Join(target, "debug", "adam-core"):        filepath.Join(libexec, "adam-core"),
		filepath.Join(target, "debug", "adam-conformance"): filepath.Join(folder, "adam-conformance"),
		sluice: filepath.Join(libexec, "sluice"),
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
	run   *exec.Cmd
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
	b := &bot{t: t, home: home, spec: filepath.Join(home, "one-bot.yaml"), calls: &atomic.Int32{}}

	// Both listen on 127.0.0.1. The body's sluice takes no address in a box's hosts, only a name.
	model := byName(fakeModel(t))
	server := byName(toolServer(t, b.calls))
	text, err := os.ReadFile(example)
	require.NoError(t, err)
	spec := map[string]any{}
	require.NoError(t, yaml.Unmarshal(text, &spec))
	llm, web := plugin(t, spec, "llm"), plugin(t, spec, "web")
	llm["box"] = map[string]any{"hosts": []any{model}, "private_hosts": []any{model}}
	llm["settings"] = map[string]any{"base_url": "http://" + model}
	address, err := url.Parse(server)
	require.NoError(t, err)
	web["box"] = map[string]any{"hosts": []any{address.Host}, "private_hosts": []any{address.Host}}
	web["settings"] = map[string]any{"url": server}
	if change != nil {
		change(spec)
	}
	text, err = yaml.Marshal(spec)
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(b.spec, text, 0o600))
	require.NoError(t, os.WriteFile(filepath.Join(home, "key"), []byte(key), 0o600))
	return b
}

func byName(address string) string { return strings.Replace(address, "127.0.0.1", "localhost", 1) }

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
	command := exec.Command(filepath.Join(programs, "adam-conformance"), "fake", "model", "--model-key", key)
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

// toolServer serves one tool, `count`, and returns its URL.
func toolServer(t *testing.T, calls *atomic.Int32) string {
	t.Helper()
	server := mcp.NewServer(&mcp.Implementation{Name: "fake", Version: "1"}, nil)
	server.AddTool(&mcp.Tool{Name: "count", InputSchema: map[string]any{"type": "object"}},
		func(context.Context, *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
			return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: fmt.Sprint(calls.Add(1))}}}, nil
		})
	served := httptest.NewServer(mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return server }, nil))
	t.Cleanup(func() {
		served.CloseClientConnections()
		served.Close()
	})
	return served.URL + "/mcp"
}

func (b *bot) command(ctx context.Context, arguments ...string) *exec.Cmd {
	command := exec.CommandContext(ctx, filepath.Join(programs, "bin", "adam"), arguments...)
	command.Env = append(os.Environ(), "HOME="+b.home, "XDG_STATE_HOME="+filepath.Join(b.home, "state"))
	return command
}

// folder is the body's.
func (b *bot) folder() string { return filepath.Join(b.home, "state", "adam", name) }

// start runs `adam run` until the test ends.
func (b *bot) start() {
	b.t.Helper()
	b.run = b.command(context.Background(), "run", b.spec, "--key", "model="+filepath.Join(b.home, "key"))
	said := &bytes.Buffer{}
	b.run.Stdout, b.run.Stderr = said, said
	require.NoError(b.t, b.run.Start())
	b.t.Cleanup(func() {
		require.NoError(b.t, b.run.Process.Signal(syscall.SIGTERM))
		ended := make(chan error, 1)
		go func() { ended <- b.run.Wait() }()
		select {
		case err := <-ended:
			assert.NoError(b.t, err, "adam run")
		case <-time.After(within):
			_ = b.run.Process.Kill()
			<-ended
			b.t.Error("adam run did not end on SIGTERM")
		}
		if b.t.Failed() {
			b.t.Logf("adam run:\n%s\ncore:\n%s\nlauncher:\n%s", said, b.log("core"), b.log("launcher"))
		}
	})
	b.wait("the launcher listens", func() bool {
		_, err := os.Stat(filepath.Join(b.folder(), "launcher.sock"))
		return err == nil
	})
}

func (b *bot) log(part string) string {
	text, err := os.ReadFile(filepath.Join(b.folder(), "logs", part+".log"))
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err.Error()
	}
	return string(text)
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

// file reads a file of the work folder. A missing one is empty.
func (b *bot) file(path string) string {
	b.t.Helper()
	content, err := os.ReadFile(filepath.Join(b.home, work, path))
	if !errors.Is(err, fs.ErrNotExist) {
		require.NoError(b.t, err)
	}
	return string(content)
}
