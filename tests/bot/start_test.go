//go:build linux

package bot_test

import (
	"context"
	"net"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/grpc"
	"google.golang.org/protobuf/proto"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
)

// helloWithin is how long the core gives a plugin to say Hello, and a little more.
const helloWithin = 12 * time.Second

// standIn takes the one call that no part of a body serves yet: the spec, which the command line
// sends to the core. It goes away when the core serves the Body contract.
type standIn struct {
	bodyv1alpha1.UnimplementedBodyServiceServer
	spec chan *bodyv1alpha1.Spec
}

func (s *standIn) GetStatus(context.Context, *bodyv1alpha1.GetStatusRequest) (*bodyv1alpha1.GetStatusResponse, error) {
	return &bodyv1alpha1.GetStatusResponse{Status: &bodyv1alpha1.Status{LauncherAnswers: true}}, nil
}

func (s *standIn) Configure(_ context.Context, request *bodyv1alpha1.ConfigureRequest) (*bodyv1alpha1.ConfigureResponse, error) {
	spec := &bodyv1alpha1.Spec{}
	if err := proto.Unmarshal(request.GetSpec(), spec); err != nil {
		return nil, err
	}
	s.spec <- spec
	return &bodyv1alpha1.ConfigureResponse{Revision: 1}, nil
}

// The command line reads the example, and the real launcher and core start its commands and files in
// a real box. It says Hello, or the core would end it.
func TestOneBot_TheCommandsAndFilesOfTheExampleStartInTheirBox(t *testing.T) {
	startsInBoxes(t, map[string]string{"desk": "adam-sandbox"})
}

// The two plugins that reach a network, each through the gateway of its box.
func TestOneBot_TheBrainAndTheToolServerOfTheExampleStartInTheirBoxes(t *testing.T) {
	startsInBoxes(t, map[string]string{"llm": "adam-brain-llm", "web": "adam-tools"})
}

// startsInBoxes starts a body of the example and holds that these plugins, by their names in the spec,
// run and are not ended.
func startsInBoxes(t *testing.T, plugins map[string]string) {
	t.Helper()
	t.Skip("blocked: the core takes its spec only over body.sock, which it does not serve yet; adam#79 brings this back")
	b := newBot(t, nil)
	b.start()

	listener, err := net.Listen("unix", filepath.Join(b.folder(), "body.sock"))
	require.NoError(t, err, "the core serves body.sock now: take the stand-in away")
	body := &standIn{spec: make(chan *bodyv1alpha1.Spec, 1)}
	server := grpc.NewServer()
	bodyv1alpha1.RegisterBodyServiceServer(server, body)
	go func() { _ = server.Serve(listener) }()
	t.Cleanup(server.Stop)

	var spec *bodyv1alpha1.Spec
	select {
	case spec = <-body.spec:
	case <-time.After(within):
		require.FailNow(t, "the command line sent no spec")
	}
	encoded, err := proto.Marshal(spec)
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(filepath.Join(b.folder(), "core", "spec"), encoded, 0o600))
	// A core reads its spec when it starts, and `adam run` starts it again.
	cores := b.processes("adam-core")
	require.Len(t, cores, 1)
	require.NoError(t, syscall.Kill(cores[0], syscall.SIGKILL))

	started := map[string]int{}
	b.wait("each plugin runs", func() bool {
		for name, program := range plugins {
			if found := b.processes(program); len(found) == 1 {
				started[name] = found[0]
			}
		}
		return len(started) == len(plugins)
	})
	// The wait is the thing tested: a plugin that says no Hello is ended only after it.
	time.Sleep(helloWithin)

	for name, program := range plugins {
		assert.Equal(t, []int{started[name]}, b.processes(program), "%s was ended", program)
		assert.NotContains(t, b.log("core"), "`"+name+"` ")
	}
}

// processes returns the running processes of this body's `adam run` and below that are this program.
func (b *bot) processes(program string) []int {
	b.t.Helper()
	entries, err := os.ReadDir("/proc")
	require.NoError(b.t, err)
	parents, named := map[int]int{}, []int{}
	for _, entry := range entries {
		pid, err := strconv.Atoi(entry.Name())
		if err != nil {
			continue
		}
		// A process that ended since the folder was read has neither file.
		stat, err := os.ReadFile(filepath.Join("/proc", entry.Name(), "stat"))
		if err != nil {
			continue
		}
		fields := strings.Fields(string(stat[strings.LastIndexByte(string(stat), ')')+1:]))
		parents[pid], _ = strconv.Atoi(fields[1])
		line, err := os.ReadFile(filepath.Join("/proc", entry.Name(), "cmdline"))
		if first, _, _ := strings.Cut(string(line), "\x00"); err == nil && filepath.Base(first) == program {
			named = append(named, pid)
		}
	}
	var found []int
	for _, pid := range named {
		for at := pid; at > 1; at = parents[at] {
			if at == b.run.Process.Pid {
				found = append(found, pid)
				break
			}
		}
	}
	return found
}
