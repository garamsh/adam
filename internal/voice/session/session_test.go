//go:build linux

package session_test

import (
	"bytes"
	"errors"
	"fmt"
	"io/fs"
	"log/slog"
	"net"
	"os"
	"os/exec"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/voice/openai"
	"github.com/garamsh/adam/internal/voice/session"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

// asProgram is set for a process of this test binary that is to be the brain.
const asProgram = "ADAM_TEST_BRAIN"

// apiKey is not a key of anything.
const apiKey = "test-key-that-must-not-leak"

func TestMain(m *testing.M) {
	if os.Getenv(asProgram) == "" {
		os.Exit(m.Run())
	}
	if err := session.Main("test", session.Model{Provider: openai.Provider, New: openai.NewAPI}); err != nil {
		slog.Error("the brain ends", "error", err)
		os.Exit(1)
	}
}

// process is a brain as the launcher starts it, with this test as its core.
type process struct {
	command *exec.Cmd
	main    net.Conn
	output  *bytes.Buffer
}

// socketPair returns one end as a connection and the other as a file for the brain.
func socketPair(t *testing.T) (net.Conn, *os.File) {
	t.Helper()
	fds, err := unix.Socketpair(unix.AF_UNIX, unix.SOCK_STREAM|unix.SOCK_CLOEXEC, 0)
	require.NoError(t, err)
	ours := os.NewFile(uintptr(fds[0]), "core")
	defer ours.Close()
	conn, err := net.FileConn(ours)
	require.NoError(t, err)
	require.NoError(t, conn.SetDeadline(time.Now().Add(20*time.Second)))
	t.Cleanup(func() { _ = conn.Close() })
	theirs := os.NewFile(uintptr(fds[1]), "plugin")
	t.Cleanup(func() { _ = theirs.Close() })
	return conn, theirs
}

// pipe gives data as a file that is read to its end.
func pipe(t *testing.T, data []byte) *os.File {
	t.Helper()
	read, write, err := os.Pipe()
	require.NoError(t, err)
	_, err = write.Write(data)
	require.NoError(t, err)
	require.NoError(t, write.Close())
	t.Cleanup(func() { _ = read.Close() })
	return read
}

// startInfo is what a launcher gives a brain whose box leads to a gateway.
func startInfo() *pluginv1.StartInfo {
	return &pluginv1.StartInfo{
		Plugin:    "voice",
		Endpoints: []*pluginv1.Endpoint{{Name: "gateway", Path: "/nowhere/gateway"}},
		Role: &pluginv1.StartInfo_Brain{Brain: &pluginv1.BrainSettings{
			Models: []*pluginv1.Model{{Provider: "openai", Name: "talker", WindowTokens: 128_000, MaxAnswerTokens: 1000}},
		}},
	}
}

func start(t *testing.T, info *pluginv1.StartInfo, key *os.File) *process {
	t.Helper()
	encoded, err := proto.Marshal(info)
	require.NoError(t, err)
	p := &process{output: &bytes.Buffer{}}
	main, theirMain := socketPair(t)
	_, theirHalt := socketPair(t)
	p.main = main
	p.command = exec.CommandContext(t.Context(), os.Args[0])
	p.command.Env = []string{asProgram + "=1"}
	p.command.Stdout, p.command.Stderr = p.output, p.output
	p.command.ExtraFiles = []*os.File{theirMain, theirHalt, pipe(t, encoded), key}
	require.NoError(t, p.command.Start())
	require.NoError(t, theirMain.Close())
	t.Cleanup(func() { _ = p.command.Process.Kill() })
	return p
}

func (p *process) hello(t *testing.T) *pluginv1.Hello {
	t.Helper()
	message := &pluginv1.PluginToCore{}
	require.NoError(t, frame.Read(p.main, message), "the brain's output: %s", p.output)
	require.NotNil(t, message.GetHello())
	return message.GetHello()
}

// greet takes the hello and tells the brain what a core tells one that has just started.
func (p *process) greet(t *testing.T) *pluginv1.Hello {
	t.Helper()
	hello := p.hello(t)
	for _, message := range []*pluginv1.CoreToPlugin{
		{Message: &pluginv1.CoreToPlugin_Welcome{Welcome: &pluginv1.Welcome{RunId: "run", NowNs: time.Now().UnixNano(), PingEveryMs: 2000, LostAfterMs: 60_000}}},
		{Message: &pluginv1.CoreToPlugin_BrainStart{BrainStart: &pluginv1.BrainStart{KeyPrefix: "t-", NextRecord: 1}}},
		{Message: &pluginv1.CoreToPlugin_BodyState{BodyState: &pluginv1.BodyState{}}},
		{Message: &pluginv1.CoreToPlugin_DeviceList{DeviceList: &pluginv1.DeviceList{}}},
		{Message: &pluginv1.CoreToPlugin_CaughtUp{CaughtUp: &pluginv1.CaughtUp{}}},
	} {
		require.NoError(t, frame.Write(p.main, message))
	}
	return hello
}

func TestRunAsksForAMicrophoneAndASpeakerOnlyAndEndsWithItsCore(t *testing.T) {
	t.Parallel()
	p := start(t, startInfo(), pipe(t, []byte(apiKey)))

	hello := p.greet(t)

	assert.Equal(t, pluginv1.Role_ROLE_BRAIN, hello.GetRole())
	kinds := map[string]bool{}
	for _, version := range hello.GetKinds() {
		kinds[version.GetName()] = true
	}
	assert.Equal(t, map[string]bool{"adam.garam.sh/microphone/v1alpha1": true, "adam.garam.sh/speaker/v1alpha1": true}, kinds)
	require.NoError(t, p.main.Close())
	assert.Error(t, p.command.Wait(), "a brain that lost its core ends")
	assert.NotContains(t, p.output.String(), apiKey)
}

func TestRunEndsWithoutAnErrorWhenItIsToldToEnd(t *testing.T) {
	t.Parallel()
	for name, meet := range map[string]func(p *process){
		"before the welcome": func(p *process) { p.hello(t) },
		"after it":           func(p *process) { p.greet(t) },
	} {
		p := start(t, startInfo(), pipe(t, []byte(apiKey)))
		meet(p)

		told := time.Now()
		require.NoError(t, p.command.Process.Signal(syscall.SIGTERM))

		assert.NoError(t, p.command.Wait(), "%s: %s", name, p.output)
		assert.Less(t, time.Since(told), 15*time.Second, "it does not wait for a welcome")
	}
}

func TestRunDoesNotStartWithoutAKeyOrAGateway(t *testing.T) {
	t.Parallel()
	closed := startInfo()
	closed.Endpoints = nil
	for why, p := range map[string]*process{
		"the start gave no key":              start(t, startInfo(), pipe(t, nil)),
		"the start gave no gateway endpoint": start(t, closed, pipe(t, []byte(apiKey))),
	} {
		var exit *exec.ExitError
		require.ErrorAs(t, p.command.Wait(), &exit)
		assert.Equal(t, 1, exit.ExitCode())
		assert.Contains(t, p.output.String(), why)
	}
}

// The key is the last thing the start gives, so a brain that still waits for its end has not read it.
func TestRunForbidsDumpsBeforeItReadsTheKey(t *testing.T) {
	t.Parallel()
	if os.Getuid() == 0 {
		t.Skip("root reads every process")
	}
	read, write, err := os.Pipe()
	require.NoError(t, err)
	defer func() { _ = write.Close() }()
	defer func() { _ = read.Close() }()
	p := start(t, startInfo(), read)

	assert.Eventually(t, func() bool {
		_, err := os.ReadFile(fmt.Sprintf("/proc/%d/environ", p.command.Process.Pid))
		return errors.Is(err, fs.ErrPermission)
	}, 10*time.Second, 10*time.Millisecond)
}
