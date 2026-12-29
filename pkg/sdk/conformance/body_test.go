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
	host := dial(t, body)

	fakes := conformance.Program(t)
	settings, err := structpb.NewStruct(map[string]any{"folder": work})
	require.NoError(t, err)
	configure(t, host, &bodyv1alpha1.Spec{
		Name: "example",
		Plugins: []*bodyv1alpha1.Plugin{
			{Name: "mind", Program: program(t, fakes, "fake", "plugin", "brain"), Role: &bodyv1alpha1.Plugin_Brain{Brain: &bodyv1alpha1.Brain{}}},
			{Name: "desk", Program: program(t, fakes, "fake", "plugin", "computer"), Settings: settings, Role: &bodyv1alpha1.Plugin_Connection{Connection: &bodyv1alpha1.Connection{}}},
		},
		Routes: []*bodyv1alpha1.Route{{Connection: "desk", Brain: "mind"}},
	})
	say(t, host, "run echo hello")
	assert.Equal(t, "done\nexit 0: hello", said(t, host, "done"))
}

// dial gives a client with a connection of its own to the body in this folder.
func dial(t *testing.T, body string) bodyv1alpha1.BodyServiceClient {
	t.Helper()
	conn, err := grpc.NewClient("unix:"+filepath.Join(body, "body.sock"), grpc.WithTransportCredentials(insecure.NewCredentials()))
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, conn.Close()) })
	return bodyv1alpha1.NewBodyServiceClient(conn)
}

func configure(t *testing.T, host bodyv1alpha1.BodyServiceClient, wanted *bodyv1alpha1.Spec) {
	t.Helper()
	spec, err := proto.Marshal(wanted)
	require.NoError(t, err)
	_, err = host.Configure(t.Context(), &bodyv1alpha1.ConfigureRequest{Spec: spec})
	require.NoError(t, err)
}

// say says a text to the body, with the text as its key.
func say(t *testing.T, host bodyv1alpha1.BodyServiceClient, text string) {
	t.Helper()
	_, err := host.Say(t.Context(), &bodyv1alpha1.SayRequest{Key: text, Source: "person", Heard: &textv1alpha1.Heard{Text: text}})
	require.NoError(t, err)
}

// said waits until the body says a text that begins so.
func said(t *testing.T, host bodyv1alpha1.BodyServiceClient, begin string) string {
	t.Helper()
	events, err := host.ReadEvents(t.Context(), &bodyv1alpha1.ReadEventsRequest{})
	require.NoError(t, err)
	for {
		next, err := events.Recv()
		require.NoError(t, err)
		if text := next.GetEvent().GetSaid().GetSay().GetText(); strings.HasPrefix(text, begin) {
			return text
		}
	}
}
