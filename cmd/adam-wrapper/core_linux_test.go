package main_test

import (
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/protobuf/proto"

	bodyv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

// output keeps what a program writes, for a test that reads it while the program runs.
type output struct {
	mu   sync.Mutex
	text bytes.Buffer
}

func (o *output) Write(p []byte) (int, error) {
	o.mu.Lock()
	defer o.mu.Unlock()
	return o.text.Write(p)
}

func (o *output) String() string {
	o.mu.Lock()
	defer o.mu.Unlock()
	return o.text.String()
}

// TestPrograms_APluginWithoutADigestStartsInACluster runs the core, the launcher and the wrapper as a Pod
// does. A spec of a cluster names no digest of a program, and the core and the wrapper have to agree on that.
func TestPrograms_APluginWithoutADigestStartsInACluster(t *testing.T) {
	t.Parallel()
	folder := pod(t)
	build := exec.CommandContext(t.Context(), "cargo", "build", "--locked", "-p", "adam-core")
	build.Dir = "../.."
	out, err := build.CombinedOutput()
	require.NoError(t, err, string(out))
	target := os.Getenv("CARGO_TARGET_DIR")
	if target == "" {
		target = "target"
	}
	if !filepath.IsAbs(target) {
		target = filepath.Join("../..", target)
	}
	body := filepath.Join(folder, "body")

	said := &output{}
	core := exec.Command(filepath.Join(target, "debug", "adam-core"), "--dir", body)
	for _, cmd := range []*exec.Cmd{launcherOf(folder), wrapperOf(folder), core} {
		cmd.Stdout, cmd.Stderr = said, said
		start(t, cmd)
	}
	defer func() {
		if t.Failed() {
			t.Log(said.String())
		}
	}()

	conn, err := grpc.NewClient("unix:"+filepath.Join(body, "body.sock"), grpc.WithTransportCredentials(insecure.NewCredentials()))
	require.NoError(t, err)
	defer conn.Close()
	spec, err := proto.Marshal(&bodyv1.Spec{
		Name: "pod",
		Plugins: []*bodyv1.Plugin{{
			Name: "hands", Program: &corev1alpha1.Program{Path: "/usr/bin/plugin"}, Box: &corev1alpha1.Box{},
			Role: &bodyv1.Plugin_Brain{Brain: &bodyv1.Brain{}},
		}},
	})
	require.NoError(t, err)
	require.EventuallyWithT(t, func(c *assert.CollectT) {
		_, err := bodyv1.NewBodyServiceClient(conn).Configure(t.Context(), &bodyv1.ConfigureRequest{Spec: spec})
		assert.NoError(c, err)
	}, 20*time.Second, 50*time.Millisecond, "the core does not take the spec")
	require.Eventually(t, func() bool {
		return bytes.Contains([]byte(said.String()), []byte("the plugin was started"))
	}, 20*time.Second, 20*time.Millisecond, "the plugin was not started")
}
