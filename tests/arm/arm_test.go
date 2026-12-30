//go:build linux

// Package arm_test runs a body that moves a simulated arm: the core, the brain that moves the arm and
// the host that holds it, each as the program that is built. What the arm did is in the log that its
// host keeps, so the tests see it also while nothing reaches the arm. The launcher and the model are
// fakes: the box of a brain is held by tests/bot, which starts another brain in the same one.
package arm_test

import (
	"context"
	"crypto/sha256"
	"fmt"
	"math"
	"net"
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
	"google.golang.org/protobuf/types/dynamicpb"
	"google.golang.org/protobuf/types/known/structpb"

	bodyv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	textv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
)

const (
	// apiKey is not a key of anything.
	apiKey = "made-up-model-key"
	// modelHost is the name of the fake model. The gateway of the fake launcher leads it to this machine.
	modelHost = "model.test"
	// within bounds each wait.
	within = 60 * time.Second

	arm   = "adam-arm"
	core  = "adam-core"
	llm   = "adam-brain-llm"
	fakes = "adam-conformance"
)

// programs is the folder with the programs.
var programs string

func TestMain(m *testing.M) {
	os.Exit(runTests(m))
}

func runTests(m *testing.M) int {
	folder, err := os.MkdirTemp("", "adam-arm-")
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
		{"go", "build", "-o", folder + "/", "./cmd/" + llm},
		{"cargo", "build", "--locked", "-p", fakes, "-p", core, "-p", arm},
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
	for _, name := range []string{core, arm, fakes} {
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

// body is one body with an arm.
type body struct {
	t *testing.T
	// home holds all that the body writes, and links to its programs, by whose paths its processes
	// are found.
	home string
	// link is what the arm has to the core.
	link *link
	// kind is what the arm's maker gives with it.
	kind []byte
}

// start starts a body whose brain moves the arm to and fro without end, and waits until it does. The
// body has these plugins and routes too.
func start(t *testing.T, more ...func(b *body, spec *bodyv1.Spec)) *body {
	t.Helper()
	// Short, for the paths of the sockets.
	home, err := os.MkdirTemp("", "arm-")
	require.NoError(t, err)
	b := &body{t: t, home: home}
	t.Cleanup(func() {
		if t.Failed() {
			t.Log(b.logs())
		}
		assert.NoError(t, os.RemoveAll(home))
	})
	require.NoError(t, os.MkdirAll(filepath.Join(b.folder(), "logs"), 0o700))
	for _, name := range []string{core, arm, llm} {
		require.NoError(t, os.Link(filepath.Join(programs, name), b.path(name)))
	}
	b.kind, err = exec.Command(b.path(arm), "kind").Output()
	require.NoError(t, err)

	read, write, err := os.Pipe()
	require.NoError(t, err)
	_, err = write.WriteString(apiKey + "\n")
	require.NoError(t, err)
	require.NoError(t, write.Close())
	b.run("launcher", filepath.Join(programs, fakes), []*os.File{read}, "fake", "launcher", "--dir", b.folder(), "--key", "model=3")
	require.NoError(t, read.Close())
	b.listens("launcher.sock")
	b.startCore()
	spec := b.spec()
	for _, add := range more {
		add(b, spec)
	}
	written, err := proto.Marshal(spec)
	require.NoError(t, err)
	_, err = b.host().Configure(t.Context(), &bodyv1.ConfigureRequest{Spec: written})
	require.NoError(t, err)

	b.link = newLink(t, b.path("link"), filepath.Join(b.folder(), "body.sock"))
	b.run("host", b.path(arm), nil, "attach", "--body", b.path("link"), "--connection", "bench", "--log", b.path("arm.log"))
	b.moves(time.Time{})
	return b
}

// folder is the body's own, as its launcher and its core have it.
func (b *body) folder() string { return b.path("bodies/b") }

func (b *body) path(name string) string { return filepath.Join(b.home, name) }

func (b *body) spec() *bodyv1.Spec {
	b.t.Helper()
	settings, err := structpb.NewStruct(map[string]any{
		"steps": []any{
			map[string]any{"after_ms": 1500, "positions": []any{1.2, 0.3, 0.9, 0.08}},
			map[string]any{"after_ms": 1500, "positions": []any{-1.2, 0.9, 0.4, 0.0}},
		},
		"rounds": 0,
	})
	require.NoError(b.t, err)
	return &bodyv1.Spec{
		Name: "bench",
		Plugins: []*bodyv1.Plugin{{
			Name: "mover", Program: b.program(arm, "brain"), Settings: settings, Box: &corev1.Box{},
			Role: &bodyv1.Plugin_Brain{Brain: &bodyv1.Brain{}},
		}},
		Routes:          []*bodyv1.Route{{Connection: "bench", Brain: "mover"}},
		Kinds:           []*bodyv1.KindPackage{{Package: b.kind}},
		HostConnections: []*bodyv1.HostConnection{{Name: "bench", Reach: pluginv1.Reach_REACH_ELSEWHERE}},
	}
}

func (b *body) program(name string, arguments ...string) *corev1.Program {
	b.t.Helper()
	content, err := os.ReadFile(b.path(name))
	require.NoError(b.t, err)
	digest := sha256.Sum256(content)
	return &corev1.Program{Path: b.path(name), Digest: digest[:], Arguments: arguments}
}

func (b *body) startCore() {
	b.t.Helper()
	b.run("core", b.path(core), nil, "--dir", b.folder())
	b.listens("body.sock")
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
		if time.Now().After(end) {
			response, err := b.host().GetStatus(b.t.Context(), &bodyv1.GetStatusRequest{})
			require.FailNow(b.t, what, "not within %s: %v %v", within, response, err)
		}
	}
}

// kill kills the one process of the body that is this program, without a word to it.
func (b *body) kill(name string) {
	b.t.Helper()
	found := b.processes(name)
	require.Len(b.t, found, 1, name)
	require.NoError(b.t, syscall.Kill(found[0], syscall.SIGKILL))
}

// processes returns the processes that were started with this program of the body and these arguments.
func (b *body) processes(line string) []int {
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
		content, _ := os.ReadFile(filepath.Join("/proc", entry.Name(), "cmdline"))
		if strings.HasPrefix(string(content), b.path(strings.ReplaceAll(line, " ", "\x00"))+"\x00") {
			found = append(found, number)
		}
	}
	return found
}

func (b *body) logs() string {
	var all strings.Builder
	for _, pattern := range []string{"*.log", "bodies/b/logs/*.log"} {
		paths, _ := filepath.Glob(b.path(pattern))
		for _, path := range paths {
			content, _ := os.ReadFile(path)
			fmt.Fprintf(&all, "%s:\n%s\n", filepath.Base(path), content[max(0, len(content)-8<<10):])
		}
	}
	return all.String()
}

// place is where the arm was, and from when on.
type place struct {
	at        time.Time
	phase     string
	positions string
}

// places is what the arm did since then.
func (b *body) places(since time.Time) []place {
	b.t.Helper()
	content, err := os.ReadFile(b.path("arm.log"))
	if os.IsNotExist(err) {
		return nil
	}
	require.NoError(b.t, err)
	var places []place
	lines := strings.Split(string(content), "\n")
	// The last one may be half of a line.
	for _, line := range lines[:len(lines)-1] {
		parts := strings.SplitN(line, " ", 3)
		require.Len(b.t, parts, 3, line)
		at, err := strconv.ParseInt(parts[0], 10, 64)
		require.NoError(b.t, err)
		if p := (place{at: time.UnixMilli(at), phase: parts[1], positions: parts[2]}); !p.at.Before(since) {
			places = append(places, p)
		}
	}
	return places
}

// moves waits until the brain moved the arm since then.
func (b *body) moves(since time.Time) {
	b.t.Helper()
	b.wait("the brain moves the arm", func() bool {
		moved := 0
		for _, p := range b.places(since) {
			if p.phase == "enabled" {
				moved++
			}
		}
		return moved > 50
	})
}

// safeWithin is the time in which the arm that is attached says that it is safe after a loss.
func (b *body) safeWithin() time.Duration {
	b.t.Helper()
	response, err := b.host().GetStatus(b.t.Context(), &bodyv1.GetStatusRequest{})
	require.NoError(b.t, err)
	units := response.GetStatus().GetUnits()
	require.Len(b.t, units, 1)
	require.Len(b.t, units[0].GetDevices(), 1)
	arms, err := kind.Parse(b.kind)
	require.NoError(b.t, err)
	values := dynamicpb.NewMessage(arms.Values)
	require.NoError(b.t, proto.Unmarshal(units[0].GetDevices()[0].GetValues(), values))
	declared := values.Get(arms.Values.Fields().ByName("safe_within_ms")).Uint()
	require.NotZero(b.t, declared)
	return time.Duration(declared) * time.Millisecond
}

// cut does this to a body whose arm moves, and looks that the arm gets safe in time and is still there
// until the end of again, which brings back what was cut.
func (b *body) cut(it, again func()) {
	b.t.Helper()
	declared := b.safeWithin()
	b.moves(time.Now())
	before := time.Now().Truncate(time.Millisecond)

	it()

	// The brain may be back so soon that the arm is safe for a moment only.
	var safe place
	b.wait("the arm is safe", func() bool {
		for _, p := range b.places(before) {
			if p.phase == "safe" {
				safe = p
				return true
			}
		}
		return false
	})
	assert.LessOrEqual(b.t, safe.at.Sub(before), declared)
	assert.Contains(b.t, safe.positions, " -1.2000 2.2000 ", "the shoulder and the elbow are at rest")
	again()
	b.moves(safe.at)
	// It let itself be moved again before it moved.
	next := b.places(safe.at)[1]
	assert.Equal(b.t, place{at: next.at, phase: "enabled", positions: safe.positions}, next)
	b.isSmooth()
}

// isSmooth looks that the arm never jumped, also not over a loss.
func (b *body) isSmooth() {
	b.t.Helper()
	places := b.places(time.Time{})
	for i, p := range places[1:] {
		from, to := strings.Fields(places[i].positions), strings.Fields(p.positions)
		for joint := range to {
			x, err := strconv.ParseFloat(from[joint], 64)
			require.NoError(b.t, err)
			y, err := strconv.ParseFloat(to[joint], 64)
			require.NoError(b.t, err)
			// The host writes each 5 ms, and later when the machine is busy.
			most := 2 * (p.at.Sub(places[i].at).Seconds() + 0.02)
			assert.LessOrEqual(b.t, math.Abs(y-x), most, "joint %d, %v after %v", joint, p, places[i])
		}
	}
}

func TestArm_IsSafeInTimeAfterItsBrainIsKilled(t *testing.T) {
	t.Parallel()
	b := start(t)
	b.cut(func() { b.kill(arm + " brain") }, func() {})
}

func TestArm_IsSafeInTimeAfterTheCoreIsKilled(t *testing.T) {
	t.Parallel()
	b := start(t)
	b.cut(func() { b.kill(core) }, b.startCore)
}

func TestArm_IsSafeInTimeAfterItsLinkIsCut(t *testing.T) {
	t.Parallel()
	b := start(t)
	b.cut(b.link.cut, b.link.mend)
}

// Nobody is told that the link stands still, and what was on it comes when it goes on.
func TestArm_IsSafeInTimeAfterItsLinkStandsStill(t *testing.T) {
	t.Parallel()
	b := start(t)
	b.cut(b.link.hold, b.link.goOn)
}

func TestArm_AndALanguageModelRunOnTheSameCore(t *testing.T) {
	t.Parallel()
	b := start(t, withModel)

	_, err := b.host().Say(t.Context(), &bodyv1.SayRequest{Key: "once", Source: "person", Heard: &textv1.Heard{Text: "Say something."}})
	require.NoError(t, err)

	asked := time.Now()
	said := b.event("the model's answer", func(event *bodyv1.Event) bool { return event.GetSaid() != nil }).GetSaid()
	assert.Equal(t, "talk", said.GetBrain())
	assert.Equal(t, "done", said.GetSay().GetText())
	b.moves(asked)
}

// withModel gives the body a brain that asks a language model and that the host talks to.
func withModel(b *body, spec *bodyv1.Spec) {
	b.t.Helper()
	address := b.serveModel()
	settings, err := structpb.NewStruct(map[string]any{"base_url": "https://" + address})
	require.NoError(b.t, err)
	spec.Plugins = append(spec.Plugins, &bodyv1.Plugin{
		Name: "talk", Program: b.program(llm), Settings: settings,
		Box: &corev1.Box{Hosts: []string{address}, PrivateHosts: []string{address}},
		Role: &bodyv1.Plugin_Brain{Brain: &bodyv1.Brain{Key: "model", Settings: &pluginv1.BrainSettings{
			Instructions: "Be brief.",
			Models:       []*pluginv1.Model{{Provider: "anthropic", Name: "claude-fake", WindowTokens: 200_000, MaxAnswerTokens: 4096}},
		}}},
	})
	spec.Routes = append(spec.Routes, &bodyv1.Route{Connection: "host", Brain: "talk", TrustedSources: []string{"person"}})
}

// serveModel starts the fake model and returns its address as the brain has it.
func (b *body) serveModel() string {
	b.t.Helper()
	b.run("model", filepath.Join(programs, fakes), nil, "fake", "model", "--model-key", apiKey, "--authority", filepath.Join(b.folder(), "authority.pem"))
	var at string
	b.wait("the model listens", func() bool {
		content, err := os.ReadFile(b.path("model.log"))
		require.NoError(b.t, err)
		var whole bool
		at, _, whole = strings.Cut(string(content), "\n")
		return whole
	})
	_, port, err := net.SplitHostPort(at)
	require.NoError(b.t, err)
	return net.JoinHostPort(modelHost, port)
}

// event reads the events of the body from the first one until one is what is looked for.
func (b *body) event(what string, wanted func(event *bodyv1.Event) bool) *bodyv1.Event {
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
