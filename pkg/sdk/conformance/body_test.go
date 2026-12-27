//go:build unix

package conformance_test

import (
	"crypto/sha256"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/structpb"

	"github.com/garamsh/adam/pkg/sdk/conformance"
	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	textv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
)

// program names a program as a spec does.
func program(t *testing.T, path string, arguments ...string) *corev1alpha1.Program {
	t.Helper()
	content, err := os.ReadFile(path)
	require.NoError(t, err)
	digest := sha256.Sum256(content)
	return &corev1alpha1.Program{Path: path, Digest: digest[:], Arguments: arguments}
}

// folders makes the folder of a body and one to work in. Their paths are short: a socket's path has at
// most 107 bytes. The work folder is outside the folder that holds all bodies, which no box may hold.
func folders(t *testing.T) (body, work string) {
	t.Helper()
	root, err := os.MkdirTemp("", "adam-")
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, os.RemoveAll(root)) })
	body, work = filepath.Join(root, "bodies", "b"), filepath.Join(root, "work")
	require.NoError(t, os.MkdirAll(body, 0o700))
	require.NoError(t, os.Mkdir(work, 0o700))
	return body, work
}

// A host, such as the command line, against a whole fake body. To try a brain or a connection of your
// own in it, name its program in the spec.
func TestStartFake_AHostTalksToABody(t *testing.T) {
	body, work := folders(t)
	conformance.StartFake(t, "body", body)
	conn, err := grpc.NewClient("unix:"+filepath.Join(body, "body.sock"), grpc.WithTransportCredentials(insecure.NewCredentials()))
	require.NoError(t, err)
	defer conn.Close()
	host := bodyv1alpha1.NewBodyServiceClient(conn)

	fakes := conformance.Program(t)
	settings, err := structpb.NewStruct(map[string]any{"folder": work})
	require.NoError(t, err)
	spec, err := proto.Marshal(&bodyv1alpha1.Spec{
		Name: "example",
		Plugins: []*bodyv1alpha1.Plugin{
			{Name: "mind", Program: program(t, fakes, "fake", "plugin", "brain"), Role: &bodyv1alpha1.Plugin_Brain{Brain: &bodyv1alpha1.Brain{}}},
			{Name: "desk", Program: program(t, fakes, "fake", "plugin", "computer"), Settings: settings, Role: &bodyv1alpha1.Plugin_Connection{Connection: &bodyv1alpha1.Connection{}}},
		},
		Routes: []*bodyv1alpha1.Route{{Connection: "desk", Brain: "mind"}},
	})
	require.NoError(t, err)
	_, err = host.Configure(t.Context(), &bodyv1alpha1.ConfigureRequest{Spec: spec})
	require.NoError(t, err)
	_, err = host.Say(t.Context(), &bodyv1alpha1.SayRequest{
		Key: "first", Source: "person", Heard: &textv1alpha1.Heard{Text: "run echo hello"},
	})
	require.NoError(t, err)

	events, err := host.ReadEvents(t.Context(), &bodyv1alpha1.ReadEventsRequest{})
	require.NoError(t, err)
	for {
		next, err := events.Recv()
		require.NoError(t, err)
		if text := next.GetEvent().GetSaid().GetSay().GetText(); strings.HasPrefix(text, "done") {
			assert.Equal(t, "done\nexit 0: hello", text)
			return
		}
	}
}
