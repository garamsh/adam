//go:build linux

// Package voice_test runs one body that talks: the core, the brain, and the microphone and the speaker
// of adam-fake-sound, each as the program that is built. The API of the model and the launcher are
// fakes: the box of the brain is held by tests/bot, which starts another brain in the same one.
package voice_test

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"errors"
	"fmt"
	"io/fs"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/structpb"

	"github.com/garamsh/adam/internal/voice/openai/openaitest"
	bodyv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	textv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
)

const (
	// apiKey is not a key of anything.
	apiKey = "test-key-that-must-not-leak"
	// host is a name that the gateway of the fake launcher leads to this machine.
	host = "voice.test"
	// within bounds each wait.
	within = 60 * time.Second
	// never is a second speech that no test waits for.
	never = time.Hour
	// speech is how long the person speaks each time.
	speech = 400 * time.Millisecond

	brain = "adam-brain-voice"
	core  = "adam-core"
	sound = "adam-fake-sound"
	fakes = "adam-conformance"
)

// programs is the folder with the programs.
var programs string

func TestMain(m *testing.M) {
	os.Exit(runTests(m))
}

func runTests(m *testing.M) int {
	folder, err := os.MkdirTemp("", "adam-voice-")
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

func build(folder string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Minute)
	defer cancel()
	for _, line := range [][]string{
		{"go", "build", "-o", folder + "/", "./cmd/" + brain},
		{"cargo", "build", "--locked", "-p", fakes, "-p", core, "-p", sound},
	} {
		command := exec.CommandContext(ctx, line[0], line[1:]...)
		command.Dir = "../.."
		if output, err := command.CombinedOutput(); err != nil {
			return fmt.Errorf("%s: %w\n%s", strings.Join(line, " "), err, output)
		}
	}
	target := os.Getenv("CARGO_TARGET_DIR")
	if target == "" {
		target = "target"
	}
	if !filepath.IsAbs(target) {
		target = filepath.Join("../..", target)
	}
	for _, name := range []string{core, sound, fakes} {
		content, err := os.ReadFile(filepath.Join(target, "debug", name))
		if err != nil {
			return err
		}
		if err := os.WriteFile(filepath.Join(folder, name), content, 0o700); err != nil {
			return err
		}
	}
	return nil
}

// attachment is how the microphone and the speaker are attached.
type attachment string

const (
	asPlugin attachment = "as a plugin"
	byHost   attachment = "by the host"
)

// attachments runs a test for each way.
func attachments(t *testing.T, test func(t *testing.T, way attachment)) {
	for _, way := range []attachment{asPlugin, byHost} {
		t.Run(string(way), func(t *testing.T) {
			t.Parallel()
			test(t, way)
		})
	}
}

// body is one body that talks, with the fakes that it asks.
type body struct {
	t   *testing.T
	way attachment
	// home holds all that the body writes, and links to its programs, by whose paths its processes
	// are found.
	home string
	api  *openaitest.API
	// address is that of the API, `<host>:<port>`.
	address string
	// secondAfter is when the person speaks again, after the speaker's first sound.
	secondAfter time.Duration
	// model and instructions are what the spec names.
	model        *pluginv1.Model
	instructions string
	// key is what the launcher gives the brain.
	key string
}

// setup is what a body is started with.
type setup struct {
	way attachment
	// handler serves the API of the model.
	handler http.Handler
	// key is what the launcher gives the brain.
	key          string
	model        *pluginv1.Model
	instructions string
	// first and second are what the person says, and secondAfter when they say the second, after the
	// speaker's first sound.
	first, second []byte
	secondAfter   time.Duration
}

// start starts a body whose API takes this key and gives these answers.
func start(t *testing.T, way attachment, secondAfter time.Duration, key string, answers ...openaitest.Answer) *body {
	t.Helper()
	api := openaitest.New(key, answers...)
	spoken := bytes.Repeat([]byte{0x01, 0x02}, samples(speech))
	b := startBody(t, setup{
		way: way, handler: api, key: apiKey, instructions: "Be brief.",
		model: &pluginv1.Model{Provider: "openai", Name: "talker", WindowTokens: 128_000, MaxAnswerTokens: 4096},
		first: spoken, second: spoken, secondAfter: secondAfter,
	})
	b.api = api
	return b
}

func startBody(t *testing.T, with setup) *body {
	t.Helper()
	way := with.way
	// Short, for the paths of the sockets.
	home, err := os.MkdirTemp("", "voice-")
	require.NoError(t, err)
	b := &body{t: t, way: way, home: home, secondAfter: with.secondAfter, model: with.model, instructions: with.instructions, key: with.key}
	t.Cleanup(func() {
		if t.Failed() {
			t.Log(strings.ReplaceAll(b.logs(), b.key, "<the key>"))
		}
		assert.NoError(t, os.RemoveAll(home))
	})
	require.NoError(t, os.MkdirAll(filepath.Join(b.folder(), "logs"), 0o700))
	for _, name := range []string{brain, core, sound} {
		require.NoError(t, os.Link(filepath.Join(programs, name), b.path(name)))
	}
	require.NoError(t, os.WriteFile(b.path("first"), with.first, 0o600))
	require.NoError(t, os.WriteFile(b.path("second"), with.second, 0o600))
	b.serve(with.handler)

	read, write, err := os.Pipe()
	require.NoError(t, err)
	_, err = write.WriteString(b.key + "\n")
	require.NoError(t, err)
	require.NoError(t, write.Close())
	b.run("launcher", filepath.Join(programs, fakes), []*os.File{read}, "fake", "launcher", "--dir", b.folder(), "--key", "voice=3")
	require.NoError(t, read.Close())
	b.listens("launcher.sock")
	b.startCore()
	spec, err := proto.Marshal(b.spec())
	require.NoError(t, err)
	_, err = b.host().Configure(t.Context(), &bodyv1.ConfigureRequest{Spec: spec})
	require.NoError(t, err)
	if way == byHost {
		b.attach()
	}
	return b
}

// folder is the body's own, as its launcher and its core have it.
func (b *body) folder() string { return b.path("bodies/b") }

func (b *body) path(name string) string { return filepath.Join(b.home, name) }

// serve starts the API, with a certificate of an authority that the box of the brain trusts.
func (b *body) serve(handler http.Handler) {
	b.t.Helper()
	certificate, authority := certificates(b.t)
	require.NoError(b.t, os.WriteFile(filepath.Join(b.folder(), "authority.pem"), authority, 0o600))
	server := httptest.NewUnstartedServer(handler)
	server.TLS = &tls.Config{Certificates: []tls.Certificate{certificate}}
	server.StartTLS()
	b.t.Cleanup(server.Close)
	_, port, err := net.SplitHostPort(server.Listener.Addr().String())
	require.NoError(b.t, err)
	b.address = net.JoinHostPort(host, port)
}

// certificates returns a certificate for the API's host and the authority, made for this test, that
// signed it.
func certificates(t *testing.T) (tls.Certificate, []byte) {
	t.Helper()
	now := time.Now()
	authorityKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	require.NoError(t, err)
	serverKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	require.NoError(t, err)
	authority := &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "test authority"}, NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour),
		IsCA: true, BasicConstraintsValid: true, KeyUsage: x509.KeyUsageCertSign,
	}
	signed, err := x509.CreateCertificate(rand.Reader, authority, authority, &authorityKey.PublicKey, authorityKey)
	require.NoError(t, err)
	server, err := x509.CreateCertificate(rand.Reader, &x509.Certificate{
		SerialNumber: big.NewInt(2), DNSNames: []string{host}, NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour),
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}, authority, &serverKey.PublicKey, authorityKey)
	require.NoError(t, err)
	return tls.Certificate{Certificate: [][]byte{server}, PrivateKey: serverKey}, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: signed})
}

func (b *body) spec() *bodyv1.Spec {
	b.t.Helper()
	settings, err := structpb.NewStruct(map[string]any{"base_url": "https://" + b.address + "/v1"})
	require.NoError(b.t, err)
	spec := &bodyv1.Spec{
		Name: "talk",
		Plugins: []*bodyv1.Plugin{{
			Name: "voice", Program: b.program(brain), Settings: settings,
			Box: &corev1.Box{Hosts: []string{b.address}, PrivateHosts: []string{b.address}},
			Role: &bodyv1.Plugin_Brain{Brain: &bodyv1.Brain{Key: "voice", Settings: &pluginv1.BrainSettings{
				Instructions: b.instructions,
				Models:       []*pluginv1.Model{b.model},
			}}},
		}},
		Routes: []*bodyv1.Route{{Connection: "room", Brain: "voice"}},
	}
	if b.way == byHost {
		spec.HostConnections = []*bodyv1.HostConnection{{Name: "room", Reach: pluginv1.Reach_REACH_ELSEWHERE}}
		return spec
	}
	settings, err = structpb.NewStruct(map[string]any{
		"first": b.path("first"), "second": b.path("second"), "second_after_ms": b.secondAfter.Milliseconds(), "heard": b.path("heard"),
	})
	require.NoError(b.t, err)
	spec.Plugins = append(spec.Plugins, &bodyv1.Plugin{
		Name: "room", Program: b.program(sound), Settings: settings,
		Role: &bodyv1.Plugin_Connection{Connection: &bodyv1.Connection{}},
	})
	return spec
}

func (b *body) program(name string) *corev1.Program {
	b.t.Helper()
	content, err := os.ReadFile(b.path(name))
	require.NoError(b.t, err)
	digest := sha256.Sum256(content)
	return &corev1.Program{Path: b.path(name), Digest: digest[:]}
}

func (b *body) startCore() {
	b.t.Helper()
	b.run("core", b.path(core), nil, "--dir", b.folder())
	b.listens("body.sock")
}

// attach starts the host that holds the microphone and the speaker.
func (b *body) attach() {
	b.t.Helper()
	b.run("host", b.path(sound), nil, "attach", "--body", b.folder(), "--connection", "room",
		"--first", b.path("first"), "--second", b.path("second"), "--second-after-ms", strconv.FormatInt(b.secondAfter.Milliseconds(), 10), "--heard", b.path("heard"))
}

// run runs a program until the test ends, with its output in a log below the home folder.
func (b *body) run(name, program string, files []*os.File, arguments ...string) {
	b.t.Helper()
	log, err := os.OpenFile(b.path(name+".log"), os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	require.NoError(b.t, err)
	command := exec.Command(program, arguments...)
	command.Stdout, command.Stderr, command.ExtraFiles = log, log, files
	require.NoError(b.t, command.Start())
	require.NoError(b.t, log.Close())
	b.t.Cleanup(func() {
		_ = command.Process.Signal(syscall.SIGTERM)
		late := time.AfterFunc(within, func() {
			b.t.Errorf("the %s did not end on SIGTERM", name)
			_ = command.Process.Kill()
		})
		defer late.Stop()
		_ = command.Wait()
	})
}

func (b *body) listens(socket string) {
	b.t.Helper()
	b.wait(socket+" is there", func() bool {
		conn, err := net.Dial("unix", filepath.Join(b.folder(), socket))
		if err != nil {
			return false
		}
		return conn.Close() == nil
	})
}

func (b *body) host() bodyv1.BodyServiceClient {
	b.t.Helper()
	conn, err := grpc.NewClient("unix:"+filepath.Join(b.folder(), "body.sock"), grpc.WithTransportCredentials(insecure.NewCredentials()))
	require.NoError(b.t, err)
	b.t.Cleanup(func() { _ = conn.Close() })
	return bodyv1.NewBodyServiceClient(conn)
}

func (b *body) wait(what string, done func() bool) {
	b.t.Helper()
	for end := time.Now().Add(within); !done(); time.Sleep(10 * time.Millisecond) {
		require.True(b.t, time.Now().Before(end), "not within %s: %s", within, what)
	}
}

// heard is what the speaker played so far.
func (b *body) heard() []openaitest.Heard {
	b.t.Helper()
	content, err := os.ReadFile(b.path("heard"))
	if !errors.Is(err, fs.ErrNotExist) {
		require.NoError(b.t, err)
	}
	return openaitest.Read(content)
}

// hears waits until so much of an answer was played.
func (b *body) hears(answer int, much time.Duration) {
	b.t.Helper()
	b.wait(fmt.Sprintf("%s of answer %d is heard", much, answer), func() bool {
		for _, run := range b.heard() {
			if run.Answer == answer && run.Samples >= samples(much) {
				return true
			}
		}
		return false
	})
}

func samples(length time.Duration) int { return int(length.Milliseconds()) * openaitest.Rate / 1000 }

// kill kills the one process of the body that is this program, without a word to it.
func (b *body) kill(name string) {
	b.t.Helper()
	found := b.processes(name)
	require.Len(b.t, found, 1, name)
	require.NoError(b.t, syscall.Kill(found[0], syscall.SIGKILL))
	b.wait(name+" is dead", func() bool {
		now := b.processes(name)
		return len(now) == 0 || now[0] != found[0]
	})
}

// processes returns the processes that were started as this program of the body.
func (b *body) processes(name string) []int {
	b.t.Helper()
	entries, err := os.ReadDir("/proc")
	require.NoError(b.t, err)
	var found []int
	for _, entry := range entries {
		number, err := strconv.Atoi(entry.Name())
		if err != nil {
			continue
		}
		// One that ended since the folder was read has no file, and one that is dead an empty one.
		line, _ := os.ReadFile(filepath.Join("/proc", entry.Name(), "cmdline"))
		if first, _, _ := strings.Cut(string(line), "\x00"); first == b.path(name) {
			found = append(found, number)
		}
	}
	return found
}

// events reads the events of the body from the first one until one is what is looked for.
func (b *body) events(what string, wanted func(event *bodyv1.Event) bool) *bodyv1.Event {
	b.t.Helper()
	ctx, cancel := context.WithTimeout(b.t.Context(), within)
	defer cancel()
	stream, err := b.host().ReadEvents(ctx, &bodyv1.ReadEventsRequest{})
	require.NoError(b.t, err)
	for {
		response, err := stream.Recv()
		require.NoError(b.t, err, "no event: %s", what)
		if event := response.GetEvent(); event != nil && wanted(event) {
			return event
		}
	}
}

func (b *body) logs() string {
	var all strings.Builder
	for _, pattern := range []string{"*.log", "bodies/b/logs/*.log"} {
		paths, _ := filepath.Glob(b.path(pattern))
		for _, path := range paths {
			content, _ := os.ReadFile(path)
			fmt.Fprintf(&all, "%s:\n%s\n", filepath.Base(path), content)
		}
	}
	return all.String()
}

func TestTalk_NewSpeechCutsTheAnswerOffAndTheBrainKnowsWhere(t *testing.T) {
	t.Parallel()
	attachments(t, func(t *testing.T, way attachment) {
		b := start(t, way, 1500*time.Millisecond, apiKey, openaitest.Answer{Sound: 20 * time.Second}, openaitest.Answer{Sound: 2 * time.Second})

		b.hears(2, 2*time.Second)

		// Nothing of the first answer after the cut, and the second one whole.
		heard := b.heard()
		require.Len(t, heard, 2)
		assert.Equal(t, 0, heard[0].From)
		assert.Less(t, heard[0].Samples, samples(20*time.Second))
		assert.Equal(t, openaitest.Heard{Answer: 2, Samples: samples(2 * time.Second)}, heard[1])
		b.wait("the API is told of the cut", func() bool { return len(b.api.Conversations()[0].Cuts) > 0 })
		talks := b.api.Conversations()
		require.Len(t, talks, 1)
		told := uint64(heard[0].Samples / (openaitest.Rate / 1000))
		assert.Equal(t, []openaitest.Cut{{Item: talks[0].Answers[0], HeardMs: told}}, talks[0].Cuts)
		assert.Empty(t, talks[0].Errors)
		// What was said before the brain was there is lost.
		assert.Greater(t, talks[0].Heard, samples(speech), "all of the second speech came")
	})
}

func TestTalk_ABrainThatIsKilledWhileItSpeaksLeavesNothingToPlay(t *testing.T) {
	t.Parallel()
	attachments(t, func(t *testing.T, way attachment) {
		b := start(t, way, never, apiKey, openaitest.Answer{Sound: 20 * time.Second}, openaitest.Answer{Sound: 2 * time.Second})
		b.hears(1, time.Second)

		b.kill(brain)

		end := b.events("the end of the first answer", func(event *bodyv1.Event) bool { return event.GetActionEnded() != nil }).GetActionEnded().GetEnd()
		assert.Equal(t, corev1.EndReason_END_REASON_SENDER_GONE, end.GetReason(), end)
		_, err := b.host().Say(t.Context(), &bodyv1.SayRequest{Key: "once", Source: "person", Heard: &textv1.Heard{Text: "Go on."}})
		require.NoError(t, err)
		b.hears(2, 2*time.Second)
		assert.Equal(t, []openaitest.Heard{
			{Answer: 1, Samples: int(end.GetPosition())}, {Answer: 2, Samples: samples(2 * time.Second)},
		}, b.heard())
		talks := b.api.Conversations()
		require.Len(t, talks, 2)
		assert.Equal(t, []string{"Message from person:\nGo on."}, talks[1].Said)
	})
}

// The person is heard anew when the microphone comes back, and is answered.
func TestTalk_ACoreThatIsKilledWhileTheBrainSpeaksLeavesNothingToPlay(t *testing.T) {
	t.Parallel()
	attachments(t, func(t *testing.T, way attachment) {
		b := start(t, way, never, apiKey, openaitest.Answer{Sound: 20 * time.Second}, openaitest.Answer{Sound: 2 * time.Second})
		b.hears(1, time.Second)

		b.kill(core)
		b.wait("what was attached to the core is gone", func() bool { return len(b.processes(sound)) == 0 })
		before := b.heard()
		b.startCore()
		if way == byHost {
			b.attach()
		}

		b.hears(2, 2*time.Second)
		require.Len(t, before, 1)
		assert.Less(t, before[0].Samples, samples(20*time.Second))
		assert.Equal(t, append(before, openaitest.Heard{Answer: 2, Samples: samples(2 * time.Second)}), b.heard())
	})
}

func TestTalk_TheKeyIsNowhereButInTheRequest(t *testing.T) {
	t.Parallel()
	b := start(t, asPlugin, 500*time.Millisecond, apiKey, openaitest.Answer{Sound: 3 * time.Second}, openaitest.Answer{Sound: time.Second})
	b.hears(2, time.Second)

	// The fake takes no other key, so the brain has it.
	assert.Zero(t, b.api.Refused())
	b.holdsNoKey()
}

// The API says the key that it refuses in its answer.
func TestTalk_ARefusedKeyIsToldToTheHostWithoutTheKey(t *testing.T) {
	t.Parallel()
	b := start(t, asPlugin, never, "another", openaitest.Answer{Sound: time.Second})

	stuck := b.events("the brain is stuck", func(event *bodyv1.Event) bool {
		return event.GetBrain().GetActivity() == corev1.BrainActivity_BRAIN_ACTIVITY_STUCK
	}).GetBrain()

	assert.Contains(t, stuck.GetMessage(), "the API refused the key: status 401")
	assert.NotZero(t, b.api.Refused())
	b.holdsNoKey()
}

// holdsNoKey looks for the key in all that the body wrote, in its events, and in the arguments and the
// environment of its processes.
func (b *body) holdsNoKey() {
	b.t.Helper()
	files := 0
	require.NoError(b.t, filepath.WalkDir(b.home, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || !entry.Type().IsRegular() {
			return err
		}
		content, err := os.ReadFile(path)
		files++
		assert.False(b.t, bytes.Contains(content, []byte(b.key)), "the key is in %s", path)
		return err
	}))
	assert.FileExists(b.t, filepath.Join(b.folder(), "logs", "voice.log"))
	assert.Greater(b.t, files, 5)

	response, err := b.host().GetStatus(b.t.Context(), &bodyv1.GetStatusRequest{})
	require.NoError(b.t, err)
	last := response.GetStatus().GetLastEvent()
	require.NotZero(b.t, last)
	b.events("the last one", func(event *bodyv1.Event) bool {
		data, err := proto.Marshal(event)
		require.NoError(b.t, err)
		assert.False(b.t, bytes.Contains(data, []byte(b.key)), "the key is in the event %d", event.GetId())
		return event.GetId() >= last
	})

	running := b.processes(brain)
	require.Len(b.t, running, 1)
	// Each thread has the programs that it started.
	threads, err := filepath.Glob(fmt.Sprintf("/proc/%d/task/*/children", running[0]))
	require.NoError(b.t, err)
	require.NotEmpty(b.t, threads)
	for _, thread := range threads {
		children, err := os.ReadFile(thread)
		if !errors.Is(err, fs.ErrNotExist) {
			require.NoError(b.t, err)
		}
		assert.Empty(b.t, string(children), "a brain that talks starts no program")
	}
	for _, name := range []string{brain, core, sound} {
		for _, number := range b.processes(name) {
			for _, file := range []string{"cmdline", "environ"} {
				// The brain lets no one but root look at its environment.
				content, err := os.ReadFile(filepath.Join("/proc", strconv.Itoa(number), file))
				if name != brain || file != "environ" {
					require.NoError(b.t, err)
				}
				assert.False(b.t, strings.Contains(string(content), b.key), "the key is in %s of %s", file, name)
			}
		}
	}
}
