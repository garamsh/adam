//go:build linux

package session_test

import (
	"bytes"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log/slog"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/structpb"

	"github.com/garamsh/adam/internal/brain/anthropic"
	"github.com/garamsh/adam/internal/brain/session"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	textv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

// asProgram is set for a process of this test binary that is to be the brain.
const asProgram = "ADAM_TEST_BRAIN"

// modelHost is reached through the gateway only: no name server knows it, and the gateway leads it to
// the fake model.
const (
	modelHost = "model.test:443"
	modelURL  = "https://model.test/api"
)

// apiKey is not a key of anything.
const apiKey = "test-key-that-must-not-leak"

func TestMain(m *testing.M) {
	// The suite's launcher sets no environment: an argument says what the process is to be.
	if len(os.Args) > 1 && os.Args[1] == asSuiteSubject {
		if err := suiteSubject(); err != nil {
			slog.Error("the brain ends", "error", err)
			os.Exit(1)
		}
		os.Exit(0)
	}
	if os.Getenv(asProgram) == "" {
		os.Exit(m.Run())
	}
	if err := program(); err != nil {
		slog.Error("the brain ends", "error", err)
		os.Exit(1)
	}
}

// program is what the command does.
func program() error {
	return session.Main("test", session.Model{
		Provider: anthropic.Provider,
		New:      anthropic.NewProvider,
	})
}

// gateway is a proxy on a Unix socket that leads to a fake model API, over TLS, and like the real one
// to no address of this machine.
type gateway struct {
	path string
	// authority is the file of the certificate of the authority that signed the fake model's.
	authority string
	// model is where the fake model listens.
	model  string
	mu     sync.Mutex
	keys   []string
	bodies []string
	// asked is the method and target of each request, those to the gateway and those to the model.
	asked []string
	// hold keeps each answer back until the brain gives the request up, which dropped then says.
	hold    bool
	arrived chan struct{}
	dropped chan struct{}
}

// certificates returns a certificate for the model's host and the authority, made for this test, that
// signed it.
func certificates(t *testing.T) (tls.Certificate, []byte) {
	now := time.Now()
	key := func() *ecdsa.PrivateKey {
		key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
		require.NoError(t, err)
		return key
	}
	authorityKey, serverKey := key(), key()
	authority := &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "test authority"}, NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour),
		IsCA: true, BasicConstraintsValid: true, KeyUsage: x509.KeyUsageCertSign,
	}
	signed, err := x509.CreateCertificate(rand.Reader, authority, authority, &authorityKey.PublicKey, authorityKey)
	require.NoError(t, err)
	host, _, err := net.SplitHostPort(modelHost)
	require.NoError(t, err)
	server, err := x509.CreateCertificate(rand.Reader, &x509.Certificate{
		SerialNumber: big.NewInt(2), DNSNames: []string{host}, NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour),
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}, authority, &serverKey.PublicKey, authorityKey)
	require.NoError(t, err)
	return tls.Certificate{Certificate: [][]byte{server}, PrivateKey: serverKey}, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: signed})
}

func newGateway(t *testing.T, folder string) *gateway {
	g := &gateway{path: filepath.Join(folder, "gateway"), authority: filepath.Join(folder, "authority.pem"), arrived: make(chan struct{}, 16), dropped: make(chan struct{}, 16)}
	certificate, authority := certificates(t)
	require.NoError(t, os.WriteFile(g.authority, authority, 0o600))

	model := httptest.NewUnstartedServer(http.HandlerFunc(g.answer))
	model.TLS = &tls.Config{Certificates: []tls.Certificate{certificate}}
	model.StartTLS()
	t.Cleanup(model.Close)
	g.model = model.Listener.Addr().String()

	listener, err := net.Listen("unix", g.path)
	require.NoError(t, err)
	proxy := httptest.NewUnstartedServer(http.HandlerFunc(g.connect))
	proxy.Listener = listener
	proxy.Start()
	t.Cleanup(proxy.Close)
	return g
}

// connect leads a CONNECT for the model's host to the fake model and refuses every other request.
func (g *gateway) connect(w http.ResponseWriter, r *http.Request) {
	g.mu.Lock()
	g.asked = append(g.asked, r.Method+" "+r.RequestURI)
	g.mu.Unlock()
	if r.Method != http.MethodConnect || r.Host != modelHost {
		http.Error(w, "not a host of the box", http.StatusForbidden)
		return
	}
	model, err := net.Dial("tcp", g.model)
	if err != nil {
		http.Error(w, err.Error(), http.StatusBadGateway)
		return
	}
	defer func() { _ = model.Close() }()
	brain, buffered, err := http.NewResponseController(w).Hijack()
	if err != nil {
		http.Error(w, err.Error(), http.StatusInternalServerError)
		return
	}
	defer func() { _ = brain.Close() }()
	if _, err := io.WriteString(brain, "HTTP/1.1 200 OK\r\n\r\n"); err != nil {
		return
	}
	go func() {
		_, _ = io.Copy(model, buffered)
		// The brain gave the connection up.
		_ = model.Close()
	}()
	_, _ = io.Copy(brain, model)
}

// answer is the fake model.
func (g *gateway) answer(w http.ResponseWriter, r *http.Request) {
	body, _ := io.ReadAll(r.Body)
	g.mu.Lock()
	g.keys = append(g.keys, r.Header.Get("Authorization"))
	g.bodies = append(g.bodies, string(body))
	g.asked = append(g.asked, r.Method+" https://"+r.Host+r.RequestURI)
	hold := g.hold
	g.mu.Unlock()
	w.Header().Set("Content-Type", "text/event-stream")
	if hold {
		g.arrived <- struct{}{}
		<-r.Context().Done()
		g.dropped <- struct{}{}
		return
	}
	_, _ = io.WriteString(w, answer)
}

const answer = `event: message_start
data: {"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"m","content":[],"stop_reason":null,"usage":{"input_tokens":1,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello to you"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}

event: message_stop
data: {"type":"message_stop"}

`

// process is a brain as the launcher starts it, with this test as its core.
type process struct {
	command *exec.Cmd
	main    net.Conn
	halt    net.Conn
	folder  string
	output  *bytes.Buffer
}

// socketPair returns one end as a connection and the other as a file for the brain.
func socketPair(t *testing.T) (net.Conn, *os.File) {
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

// pipe gives data as a file that is read to its end, without putting it on a disk.
func pipe(t *testing.T, data []byte) *os.File {
	read, write, err := os.Pipe()
	require.NoError(t, err)
	_, err = write.Write(data)
	require.NoError(t, err)
	require.NoError(t, write.Close())
	t.Cleanup(func() { _ = read.Close() })
	return read
}

// startInfo is what a launcher gives a brain whose box leads to the gateway and whose model is at
// modelURL.
func startInfo(t *testing.T, g *gateway) *pluginv1.StartInfo {
	settings, err := structpb.NewStruct(map[string]any{"base_url": modelURL})
	require.NoError(t, err)
	return &pluginv1.StartInfo{
		Plugin:    "llm",
		Settings:  settings,
		Endpoints: []*pluginv1.Endpoint{{Name: "gateway", Path: g.path}},
		Role: &pluginv1.StartInfo_Brain{Brain: &pluginv1.BrainSettings{
			Instructions: "Do the work.",
			Models:       []*pluginv1.Model{{Provider: "anthropic", Name: "m", WindowTokens: 200_000, MaxAnswerTokens: 1000}},
		}},
	}
}

func start(t *testing.T, g *gateway) *process {
	return startWith(t, g, startInfo(t, g))
}

func startWith(t *testing.T, g *gateway, info *pluginv1.StartInfo) *process {
	authority := g.authority
	encoded, err := proto.Marshal(info)
	require.NoError(t, err)
	p := &process{folder: t.TempDir(), output: &bytes.Buffer{}}
	main, theirMain := socketPair(t)
	halt, theirHalt := socketPair(t)
	p.main, p.halt = main, halt
	p.command = exec.CommandContext(t.Context(), os.Args[0])
	// The standard way to name the authorities that a program trusts.
	p.command.Env = []string{asProgram + "=1", "GOTRACEBACK=crash", "SSL_CERT_FILE=" + authority}
	p.command.Dir = p.folder
	p.command.Stdout, p.command.Stderr = p.output, p.output
	p.command.ExtraFiles = []*os.File{theirMain, theirHalt, pipe(t, encoded), pipe(t, []byte(apiKey+"\n"))}
	require.NoError(t, p.command.Start())
	require.NoError(t, theirMain.Close())
	require.NoError(t, theirHalt.Close())
	t.Cleanup(func() { _ = p.command.Process.Kill() })
	return p
}

func (p *process) read(t *testing.T) *pluginv1.PluginToCore {
	message := &pluginv1.PluginToCore{}
	require.NoError(t, frame.Read(p.main, message), "the brain's output: %s", p.output)
	return message
}

func (p *process) send(t *testing.T, message *pluginv1.CoreToPlugin) {
	require.NoError(t, frame.Write(p.main, message))
}

// greet takes the hello and tells the brain what a core tells one that has just started.
func (p *process) greet(t *testing.T) *pluginv1.Hello {
	hello := p.read(t).GetHello()
	require.NotNil(t, hello)
	p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_Welcome{Welcome: &pluginv1.Welcome{RunId: "run", NowNs: time.Now().UnixNano(), PingEveryMs: 2000, LostAfterMs: 60_000}}})
	p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_BrainStart{BrainStart: &pluginv1.BrainStart{KeyPrefix: "t-", NextRecord: 1}}})
	p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_BodyState{BodyState: &pluginv1.BodyState{}}})
	chat := &corev1.Device{Number: 1, Name: "chat", Kind: &corev1.KindVersion{Name: "adam.garam.sh/text/v1alpha1"}}
	p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_DeviceList{DeviceList: &pluginv1.DeviceList{Devices: []*corev1.Device{chat}}}})
	said := &pluginv1.Input{Number: 1, What: &pluginv1.Input_Said{Said: &pluginv1.HostSaid{Source: "a person", Heard: &textv1.Heard{Text: "hello"}}}}
	p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_Input{Input: said}})
	p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_CaughtUp{CaughtUp: &pluginv1.CaughtUp{}}})
	return hello
}

// serve plays the core until the brain has said something and is idle. It returns the words and
// all that the brain sent.
func (p *process) serve(t *testing.T) (string, []string) {
	return p.serveUntil(t, corev1.BrainActivity_BRAIN_ACTIVITY_IDLE)
}

// serveUntil is serve up to a report of this activity.
func (p *process) serveUntil(t *testing.T, activity corev1.BrainActivity) (string, []string) {
	var words string
	var sent []string
	for {
		message := p.read(t)
		sent = append(sent, message.String())
		switch m := message.GetMessage().(type) {
		case *pluginv1.PluginToCore_StateWrite:
			if m.StateWrite.GetPart().GetLast() {
				p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateStored{StateStored: &pluginv1.StateStored{}}})
				sent = append(sent, string(m.StateWrite.GetPart().GetData()))
			}
		case *pluginv1.PluginToCore_AskAction:
			state := &pluginv1.ActionState{RepeatKey: m.AskAction.GetRepeatKey(), State: &pluginv1.ActionState_NotStarted{NotStarted: &pluginv1.NotStarted{}}}
			p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionState{ActionState: state}})
		case *pluginv1.PluginToCore_SendAction:
			content := &corev1.ActionContent{}
			require.NoError(t, proto.Unmarshal(m.SendAction.GetContent(), content))
			say := &textv1.Say{}
			require.NoError(t, proto.Unmarshal(content.GetArguments(), say))
			words = say.GetText()
			key := m.SendAction.GetRepeatKey()
			p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionAccepted{ActionAccepted: &pluginv1.ActionAccepted{RepeatKey: key}}})
			p.send(t, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionEnd{ActionEnd: &pluginv1.ActionEnd{RepeatKey: key, End: &corev1.End{Outcome: corev1.Outcome_OUTCOME_DONE}}}})
		case *pluginv1.PluginToCore_BrainReport:
			if (words != "" || activity != corev1.BrainActivity_BRAIN_ACTIVITY_IDLE) && m.BrainReport.GetActivity() == activity {
				return words, sent
			}
		}
	}
}

func TestRunTalksToTheModelThroughTheGatewayAndAnswersTheHost(t *testing.T) {
	t.Parallel()
	g := newGateway(t, t.TempDir())
	p := start(t, g)

	hello := p.greet(t)
	words, sent := p.serve(t)

	assert.Equal(t, pluginv1.Role_ROLE_BRAIN, hello.GetRole())
	kinds := map[string]bool{}
	for _, version := range hello.GetKinds() {
		kinds[version.GetName()] = true
	}
	assert.Equal(t, map[string]bool{
		"adam.garam.sh/text/v1alpha1": true, "adam.garam.sh/command/v1alpha1": true,
		"adam.garam.sh/files/v1alpha1": true, "adam.garam.sh/tools/v1alpha1": true,
	}, kinds, "it is given no device of a kind that it cannot use")
	assert.Equal(t, "hello to you", words)
	assert.Equal(t, []string{"Bearer " + apiKey}, g.keys)
	assert.Equal(t, []string{"CONNECT " + modelHost, "POST " + modelURL + "/v1/messages"}, g.asked)
	require.Len(t, g.bodies, 1)
	assert.NotContains(t, g.bodies[0], apiKey)
	for _, message := range append(sent, hello.String()) {
		assert.NotContains(t, message, apiKey)
	}

	require.NoError(t, p.main.Close())
	assert.Error(t, p.command.Wait(), "a brain that lost its core ends")
	assert.NotContains(t, p.output.String(), apiKey)
}

// halted tells the brain on the halt socket alone and takes its answer.
func (p *process) halted(t *testing.T, message *pluginv1.HaltToPlugin, epoch uint64) {
	require.NoError(t, frame.Write(p.halt, message))
	done := &pluginv1.HaltToCore{}
	require.NoError(t, frame.Read(p.halt, done), "the brain's output: %s", p.output)
	assert.Equal(t, epoch, done.GetHaltDone().GetEpoch())
}

func TestRunGivesUpTheModelCallAtAHaltAndAnswersARelease(t *testing.T) {
	t.Parallel()
	g := newGateway(t, t.TempDir())
	g.hold = true
	p := start(t, g)
	p.greet(t)
	// The brain's writes are answered until its request is with the model.
	go p.store()
	select {
	case <-g.arrived:
	case <-time.After(20 * time.Second):
		require.Fail(t, "the model was not asked", p.output.String())
	}

	p.halted(t, &pluginv1.HaltToPlugin{Message: &pluginv1.HaltToPlugin_Halt{Halt: &pluginv1.Halt{Epoch: 7}}}, 7)

	select {
	case <-g.dropped:
	case <-time.After(20 * time.Second):
		assert.Fail(t, "the request was not given up", p.output.String())
	}
	p.halted(t, &pluginv1.HaltToPlugin{Message: &pluginv1.HaltToPlugin_Release{Release: &pluginv1.Release{Epoch: 8}}}, 8)
}

// store plays a core that only stores what the brain writes, until the channel closes.
func (p *process) store() {
	for {
		message := &pluginv1.PluginToCore{}
		if frame.Read(p.main, message) != nil {
			return
		}
		if write := message.GetStateWrite(); write.GetPart().GetLast() {
			if frame.Write(p.main, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateStored{StateStored: &pluginv1.StateStored{}}}) != nil {
				return
			}
		}
	}
}

func TestRunEndsWithoutAnErrorWhenItIsToldToEnd(t *testing.T) {
	t.Parallel()
	p := start(t, newGateway(t, t.TempDir()))
	p.greet(t)
	p.serve(t)

	require.NoError(t, p.command.Process.Signal(syscall.SIGTERM))

	assert.NoError(t, p.command.Wait(), p.output.String())
}

// The key is the last thing the start gives, so a brain that still waits for its end has not read
// it. A process that dumps nothing also keeps its memory and environment from others of its user.
func TestRunForbidsDumpsBeforeItReadsTheKey(t *testing.T) {
	t.Parallel()
	if os.Getuid() == 0 {
		t.Skip("root reads every process")
	}
	read, write, err := os.Pipe()
	require.NoError(t, err)
	defer func() { _ = write.Close() }()
	defer func() { _ = read.Close() }()
	_, theirMain := socketPair(t)
	_, theirHalt := socketPair(t)
	command := exec.CommandContext(t.Context(), os.Args[0])
	command.Env = []string{asProgram + "=1"}
	command.ExtraFiles = []*os.File{theirMain, theirHalt, pipe(t, nil), read}
	require.NoError(t, command.Start())
	t.Cleanup(func() { _ = command.Process.Kill(); _ = command.Wait() })

	assert.Eventually(t, func() bool {
		_, err := os.ReadFile(fmt.Sprintf("/proc/%d/environ", command.Process.Pid))
		return errors.Is(err, fs.ErrPermission)
	}, 10*time.Second, 10*time.Millisecond)
}

// The launcher starts a plugin with a limit of 0 on a core's size. The test sets none, so that what
// is shown is that the brain forbids the dump itself.
func TestRunLeavesNoCoreDumpAndNoKeyAfterACrash(t *testing.T) {
	t.Parallel()
	var limit syscall.Rlimit
	require.NoError(t, syscall.Getrlimit(syscall.RLIMIT_CORE, &limit))
	p := start(t, newGateway(t, t.TempDir()))
	p.greet(t)
	p.serve(t)

	require.NoError(t, p.command.Process.Signal(syscall.SIGQUIT))
	_ = p.command.Wait()

	status, ok := p.command.ProcessState.Sys().(syscall.WaitStatus)
	require.True(t, ok)
	require.True(t, status.Signaled(), "the brain did not crash: %s", p.command.ProcessState)
	assert.False(t, status.CoreDump(), "a core was dumped, with the limit at %d", limit.Cur)
	assert.Contains(t, p.output.String(), "goroutine ")
	assert.NotContains(t, p.output.String(), apiKey)
	require.NoError(t, filepath.WalkDir(p.folder, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		data, err := os.ReadFile(path)
		assert.NotContains(t, string(data), apiKey, "the key is in %s", path)
		return err
	}))
}

// refused waits for a brain that does not start and returns what it said.
func (p *process) refused(t *testing.T) string {
	var exit *exec.ExitError
	require.ErrorAs(t, p.command.Wait(), &exit)
	require.Equal(t, 1, exit.ExitCode(), p.output.String())
	return p.output.String()
}

func TestRunRefusesToStartWithoutAGateway(t *testing.T) {
	t.Parallel()
	g := newGateway(t, t.TempDir())
	info := startInfo(t, g)
	info.Endpoints = nil

	p := startWith(t, g, info)

	assert.Contains(t, p.refused(t), "the start gave no gateway endpoint")
}

func TestRunAsksTheProvidersOwnAddressByDefault(t *testing.T) {
	t.Parallel()
	g := newGateway(t, t.TempDir())
	info := startInfo(t, g)
	info.Settings = nil
	p := startWith(t, g, info)
	p.greet(t)

	go p.store()

	assert.Eventually(t, func() bool {
		g.mu.Lock()
		defer g.mu.Unlock()
		return len(g.asked) > 0 && g.asked[0] == "CONNECT api.anthropic.com:443"
	}, 20*time.Second, 10*time.Millisecond)
}

func TestRunSaysThatTheGatewayBlocksAnAddressAndStops(t *testing.T) {
	t.Parallel()
	g := newGateway(t, t.TempDir())
	info := startInfo(t, g)
	var err error
	info.Settings, err = structpb.NewStruct(map[string]any{"base_url": "https://elsewhere.test"})
	require.NoError(t, err)
	p := startWith(t, g, info)
	p.greet(t)

	words, sent := p.serveUntil(t, corev1.BrainActivity_BRAIN_ACTIVITY_STUCK)

	assert.Contains(t, words+strings.Join(sent, "\n"), "the box's gateway blocked the model's address: look at the hosts and private_hosts of the brain's box")
	assert.NotContains(t, strings.Join(sent, "\n"), "the key was refused")
	g.mu.Lock()
	defer g.mu.Unlock()
	assert.Equal(t, []string{"CONNECT elsewhere.test:443"}, g.asked, "a refused address is not asked again")
}

// settingRefused starts a brain with these settings and returns what it says when it does not start.
func settingRefused(t *testing.T, g *gateway, settings map[string]any) string {
	info := startInfo(t, g)
	var err error
	info.Settings, err = structpb.NewStruct(settings)
	require.NoError(t, err)

	said := startWith(t, g, info).refused(t)

	assert.Contains(t, said, "the setting")
	assert.NotContains(t, said, "secret-word")
	return said
}

func TestRunRefusesASettingThatCouldSendTheKeyAstray(t *testing.T) {
	t.Parallel()
	const (
		notAnAddress = "is not an address"
		spelling     = "is not in ASCII or has an empty label"
		parts        = "holds a user name, a query or a fragment"
		notHTTPS     = "is not https"
		numbers      = "not an IP address written in full"
		port         = "a port that is not from 1 to 65535"
		thisMachine  = "a model on this machine cannot be reached from the brain's box"
	)
	g := newGateway(t, t.TempDir())
	for why, addresses := range map[string][]string{
		notAnAddress: {"model.example"},
		parts: {
			"https://someone:secret-word@model.example", "https://model.example/api?to=secret-word",
			"https://model.example/api?", "https://model.example/#secret-word", "https://model.example/api#",
		},
		spelling: {
			"https://\uff4cocalhost", "https://%ef%bd%8cocalhost", "https://127\u30020\u30020\u30021", "https://localhost\u3002",
			"https://localhost..", "https://127.0.0.1..", "https://.model.example", "https://m\u00fcnchen.example",
		},
		notHTTPS: {"http://model.example/api", "ftp://model.example", "http://10.0.0.5"},
		numbers:  {"https://127.1", "https://2130706433", "https://0x7f000001", "https://10.0.0.5.", "https://model.0x1f"},
		port:     {"https://model.example:0", "https://model.example:65536", "https://model.example:"},
		thisMachine: {
			"http://localhost:8080", "https://localhost", "https://LOCALHOST.", "https://model.localhost",
			"https://127.0.0.1", "https://127.0.0.2:8443", "https://[::1]", "https://0.0.0.0", "https://[::]",
			"https://[::ffff:127.0.0.1]", "https://[::ffff:0.0.0.0]", "https://[::1%25lo]", "https://[64:ff9b::7f00:1]", "https://[::127.0.0.1]",
		},
	} {
		for _, address := range addresses {
			t.Run(address, func(t *testing.T) {
				t.Parallel()
				assert.Contains(t, settingRefused(t, g, map[string]any{"base_url": address}), why)
			})
		}
	}
	for name, settings := range map[string]map[string]any{
		"not a text":          {"base_url": 7},
		"a setting of no one": {"base_uri": "https://model.example"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			settingRefused(t, g, settings)
		})
	}
}

func TestRunTakesAnIPAddressOfAnotherMachine(t *testing.T) {
	t.Parallel()
	for _, address := range []string{"https://10.0.0.5:8443", "https://[2001:db8::5]/api"} {
		t.Run(address, func(t *testing.T) {
			t.Parallel()
			g := newGateway(t, t.TempDir())
			info := startInfo(t, g)
			var err error
			info.Settings, err = structpb.NewStruct(map[string]any{"base_url": address})
			require.NoError(t, err)

			p := startWith(t, g, info)

			// It starts: its hello comes.
			p.greet(t)
		})
	}
}

func TestRunEndsAtOnceWhenItIsToldToEndBeforeTheWelcome(t *testing.T) {
	t.Parallel()
	p := start(t, newGateway(t, t.TempDir()))
	require.NotNil(t, p.read(t).GetHello())

	require.NoError(t, p.command.Process.Signal(syscall.SIGTERM))

	ended := make(chan error, 1)
	go func() { ended <- p.command.Wait() }()
	select {
	case err := <-ended:
		assert.NoError(t, err, p.output.String())
	case <-time.After(10 * time.Second):
		assert.Fail(t, "it waits for the welcome still")
	}
}
