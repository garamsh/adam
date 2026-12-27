package cli_test

// The programs a body runs, as small stand-ins. The test binary is each of them when it is started
// under that name, so the command line starts, signals and ends real processes.

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/status"
	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	textv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
)

func TestMain(m *testing.M) {
	switch filepath.Base(os.Args[0]) {
	case "adam-core":
		runFakeCore(os.Args[2])
	case "adam-launcher":
		runFakeLauncher(os.Args[2], os.Args[3:])
	default:
		os.Exit(m.Run())
	}
}

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

// started is what a stand-in writes of each of its starts.
type started struct {
	PID  int
	Args []string
	Env  []string
	Keys map[string]string
}

func noteStart(folder string, keys map[string]string) {
	must(os.MkdirAll(folder, 0o700))
	line, err := json.Marshal(started{PID: os.Getpid(), Args: os.Args, Env: os.Environ(), Keys: keys})
	must(err)
	file, err := os.OpenFile(filepath.Join(folder, "starts"), os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
	must(err)
	_, err = file.Write(append(line, '\n'))
	must(err)
	must(file.Close())
}

// runFakeLauncher reads its keys and answers each byte on its socket.
func runFakeLauncher(dir string, args []string) {
	keys := map[string]string{}
	for i := 0; i+1 < len(args); i += 2 {
		name, descriptor, _ := strings.Cut(args[i+1], "=")
		fd, err := strconv.Atoi(descriptor)
		must(err)
		value, err := io.ReadAll(os.NewFile(uintptr(fd), name))
		must(err)
		keys[name] = string(value)
	}
	socket := filepath.Join(dir, "launcher.sock")
	_ = os.Remove(socket)
	listener, err := net.Listen("unix", socket)
	must(err)
	noteStart(filepath.Join(dir, "launcher"), keys)
	for {
		conn, err := listener.Accept()
		must(err)
		go func() {
			defer conn.Close()
			_, _ = io.CopyN(conn, conn, 1)
		}()
	}
}

// coreState is what the stand-in of the core keeps on its disk.
type coreState struct {
	Spec     []byte
	Revision uint64
	Halted   bool
	Number   uint64
	Inputs   map[string]uint64
	// Events are serialized Events.
	Events [][]byte
}

type fakeCore struct {
	bodyv1alpha1.UnimplementedBodyServiceServer

	dir    string
	mu     sync.Mutex
	state  coreState
	listen net.Listener
}

func runFakeCore(dir string) {
	core := &fakeCore{dir: dir, state: coreState{Inputs: map[string]uint64{}}}
	folder := filepath.Join(dir, "core")
	must(os.MkdirAll(folder, 0o700))
	if saved, err := os.ReadFile(filepath.Join(folder, "state.json")); err == nil {
		must(json.Unmarshal(saved, &core.state))
	}
	socket := filepath.Join(dir, "body.sock")
	_ = os.Remove(socket)
	listener, err := net.Listen("unix", socket)
	must(err)
	server := grpc.NewServer()
	bodyv1alpha1.RegisterBodyServiceServer(server, core)
	noteStart(folder, nil)
	must(server.Serve(listener))
}

func (c *fakeCore) save() {
	encoded, err := json.Marshal(c.state)
	must(err)
	path := filepath.Join(c.dir, "core", "state.json")
	must(os.WriteFile(path+".new", encoded, 0o600))
	must(os.Rename(path+".new", path))
}

func (c *fakeCore) add(source, kind string, event *bodyv1alpha1.Event) {
	event.Id = uint64(len(c.state.Events)) + 1
	event.Source, event.Type, event.Time = source, kind, timestamppb.Now()
	encoded, err := proto.Marshal(event)
	must(err)
	c.state.Events = append(c.state.Events, encoded)
}

func (c *fakeCore) Configure(_ context.Context, request *bodyv1alpha1.ConfigureRequest) (*bodyv1alpha1.ConfigureResponse, error) {
	spec := &bodyv1alpha1.Spec{}
	must(proto.Unmarshal(request.GetSpec(), spec))
	if spec.GetInternetLimited() {
		return nil, status.Error(codes.InvalidArgument, "internet_limited: refused by the stand-in")
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if string(c.state.Spec) != string(request.GetSpec()) {
		c.state.Spec = request.GetSpec()
		c.state.Revision++
		c.save()
	}
	return &bodyv1alpha1.ConfigureResponse{Revision: c.state.Revision}, nil
}

func launcherAnswers(dir string) bool {
	conn, err := net.DialTimeout("unix", filepath.Join(dir, "launcher.sock"), 200*time.Millisecond)
	if err != nil {
		return false
	}
	defer conn.Close()
	_ = conn.SetDeadline(time.Now().Add(200 * time.Millisecond))
	if _, err := conn.Write([]byte{1}); err != nil {
		return false
	}
	_, err = bufio.NewReader(conn).ReadByte()
	return err == nil
}

func (c *fakeCore) status() *bodyv1alpha1.Status {
	return &bodyv1alpha1.Status{
		Revision:  c.state.Revision,
		Halt:      c.halt(),
		LastEvent: uint64(len(c.state.Events)),
	}
}

func (c *fakeCore) halt() *bodyv1alpha1.HaltState {
	return &bodyv1alpha1.HaltState{Halted: c.state.Halted, By: "host", Number: c.state.Number}
}

func (c *fakeCore) GetStatus(context.Context, *bodyv1alpha1.GetStatusRequest) (*bodyv1alpha1.GetStatusResponse, error) {
	answers := launcherAnswers(c.dir)
	c.mu.Lock()
	defer c.mu.Unlock()
	result := c.status()
	result.LauncherAnswers = answers
	return &bodyv1alpha1.GetStatusResponse{Status: result}, nil
}

func (c *fakeCore) Say(_ context.Context, request *bodyv1alpha1.SayRequest) (*bodyv1alpha1.SayResponse, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if input, taken := c.state.Inputs[request.GetKey()]; taken {
		return &bodyv1alpha1.SayResponse{Input: input}, nil
	}
	input := uint64(len(c.state.Inputs)) + 1
	c.state.Inputs[request.GetKey()] = input
	c.add("core", "input", &bodyv1alpha1.Event{Data: &bodyv1alpha1.Event_Input{Input: &bodyv1alpha1.InputTaken{
		Brain: "llm",
		Input: &pluginv1alpha1.Input{Number: input, What: &pluginv1alpha1.Input_Said{Said: &pluginv1alpha1.HostSaid{
			Source: request.GetSource(), Heard: request.GetHeard(),
		}}},
	}}})
	c.add("llm", "said", &bodyv1alpha1.Event{Data: &bodyv1alpha1.Event_Said{Said: &bodyv1alpha1.Said{
		Brain: "llm", Say: &textv1alpha1.Say{Text: "echo: " + request.GetHeard().GetText()},
	}}})
	c.save()
	return &bodyv1alpha1.SayResponse{Input: input}, nil
}

func (c *fakeCore) Halt(context.Context, *bodyv1alpha1.HaltRequest) (*bodyv1alpha1.HaltResponse, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.state.Halted = true
	c.state.Number++
	c.add("core", "halt", &bodyv1alpha1.Event{Data: &bodyv1alpha1.Event_Halt{Halt: c.halt()}})
	c.save()
	return &bodyv1alpha1.HaltResponse{Number: c.state.Number}, nil
}

func (c *fakeCore) Resume(_ context.Context, request *bodyv1alpha1.ResumeRequest) (*bodyv1alpha1.ResumeResponse, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	switch number := request.GetNumber(); {
	case number > c.state.Number:
		return nil, status.Error(codes.InvalidArgument, "no halt has that number")
	case number < c.state.Number && c.state.Halted:
		return nil, status.Error(codes.FailedPrecondition, "a newer halt is in force")
	}
	c.state.Halted = false
	c.save()
	return &bodyv1alpha1.ResumeResponse{Halt: c.halt()}, nil
}

// ReadEvents answers a cursor below the number in the file core/expired with `expired`.
func (c *fakeCore) ReadEvents(request *bodyv1alpha1.ReadEventsRequest, stream grpc.ServerStreamingServer[bodyv1alpha1.ReadEventsResponse]) error {
	after := request.GetAfter()
	if text, err := os.ReadFile(filepath.Join(c.dir, "core", "expired")); err == nil {
		kept, err := strconv.ParseUint(string(text), 10, 64)
		must(err)
		if after < kept {
			c.mu.Lock()
			now := c.status()
			c.mu.Unlock()
			after = kept
			if err := stream.Send(&bodyv1alpha1.ReadEventsResponse{Message: &bodyv1alpha1.ReadEventsResponse_Expired{
				Expired: &bodyv1alpha1.Expired{Status: now, After: kept},
			}}); err != nil {
				return err
			}
		}
	}
	for {
		c.mu.Lock()
		events := c.state.Events
		c.mu.Unlock()
		for ; after < uint64(len(events)); after++ {
			event := &bodyv1alpha1.Event{}
			must(proto.Unmarshal(events[after], event))
			if err := stream.Send(&bodyv1alpha1.ReadEventsResponse{
				Message: &bodyv1alpha1.ReadEventsResponse_Event{Event: event},
			}); err != nil {
				return err
			}
		}
		select {
		case <-stream.Context().Done():
			return nil
		case <-time.After(10 * time.Millisecond):
		}
	}
}

// configured returns the spec the stand-in of the core took.
func configured(t *testing.T, body string) string {
	t.Helper()
	saved, err := os.ReadFile(filepath.Join(body, "core", "state.json"))
	if err != nil {
		t.Fatal(err)
	}
	var state coreState
	if err := json.Unmarshal(saved, &state); err != nil {
		t.Fatal(err)
	}
	spec := &bodyv1alpha1.Spec{}
	if err := proto.Unmarshal(state.Spec, spec); err != nil {
		t.Fatal(err)
	}
	text, err := protojson.MarshalOptions{UseProtoNames: true}.Marshal(spec)
	if err != nil {
		t.Fatal(err)
	}
	return string(text)
}
