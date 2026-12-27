//go:build cluster

package wrapper_test

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// Moved by: the PM, by hand.
const shellImage = "busybox@sha256:ab3c17bffe320906cb217e1ef8d840a2c188a4a133b53216f6f10acb6360981d" // 1.37-musl

// inPod says that this is the program of the launcher's container.
const inPod = "ADAM_TEST_IN_POD"

// kubectl runs against the cluster that the environment names.
func kubectl(t *testing.T, input []byte, arguments ...string) (string, error) {
	t.Helper()
	cmd := exec.CommandContext(t.Context(), "kubectl", append([]string{
		"--context", os.Getenv("ADAM_TEST_CONTEXT"), "--namespace", os.Getenv("ADAM_TEST_NAMESPACE"), "--request-timeout=60s",
	}, arguments...)...)
	cmd.Stdin = bytes.NewReader(input)
	out, err := cmd.CombinedOutput()
	return string(out), err
}

// TestCluster_PluginsOfOnePodAreKeptApart makes a Pod with a launcher and two plugin containers, puts this
// program into it, and runs TestInPod there.
func TestCluster_PluginsOfOnePodAreKeptApart(t *testing.T) {
	if os.Getenv(inPod) != "" {
		t.Skip("this is the Pod of that test")
	}
	for _, name := range []string{"KUBECONFIG", "ADAM_TEST_CONTEXT", "ADAM_TEST_NAMESPACE"} {
		require.NotEmpty(t, os.Getenv(name), "the test needs a cluster: %s is not set", name)
	}
	for _, name := range []string{"pod.yaml", "network-policy.yaml"} {
		out, err := kubectl(t, nil, "apply", "--dry-run=server", "--filename", filepath.Join("..", "..", "deploy", name))
		require.NoError(t, err, out)
	}

	// The nodes' processor, which need not be this machine's.
	arch, err := kubectl(t, nil, "get", "nodes", "--output", "jsonpath={.items[0].status.nodeInfo.architecture}")
	require.NoError(t, err, arch)
	program := filepath.Join(t.TempDir(), "program")
	build := exec.Command("go", "test", "-tags", "cluster", "-c", "-o", program, ".")
	build.Env = append(os.Environ(), "CGO_ENABLED=0", "GOOS=linux", "GOARCH="+arch)
	said, err := build.CombinedOutput()
	require.NoError(t, err, string(said))
	content, err := os.ReadFile(program)
	require.NoError(t, err)

	name := fmt.Sprintf("adam-wrapper-test-%d", time.Now().UnixNano())
	manifest, err := json.Marshal(testPod(name, arch))
	require.NoError(t, err)
	t.Cleanup(func() {
		cmd := exec.Command("kubectl", "--context", os.Getenv("ADAM_TEST_CONTEXT"), "--namespace", os.Getenv("ADAM_TEST_NAMESPACE"),
			"delete", "pod", name, "--ignore-not-found", "--grace-period=0", "--force")
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Errorf("the Pod %s is left: %v: %s", name, err, out)
		}
	})
	out, err := kubectl(t, manifest, "create", "--filename", "-")
	require.NoError(t, err, out)
	require.EventuallyWithT(t, func(c *assert.CollectT) {
		out, err := kubectl(t, nil, "get", "pod", name, "--output", "jsonpath={.status.initContainerStatuses[0].state.running.startedAt}")
		assert.NoError(c, err)
		assert.NotEmpty(c, out)
	}, 3*time.Minute, time.Second, "the Pod does not come up")
	out, err = kubectl(t, content, "exec", "--stdin", name, "--container", "load", "--", "sh", "-c",
		"cat >/run/adam/bin/new && chmod 0555 /run/adam/bin/new && mv /run/adam/bin/new "+programPath)
	require.NoError(t, err, out)
	out, err = kubectl(t, nil, "wait", "--for=condition=Ready", "--timeout=60s", "pod/"+name)
	require.NoError(t, err, out)

	out, err = kubectl(t, nil, "exec", name, "--container", "launcher", "--", "env", inPod+"=1", "TMPDIR=/tmp",
		programPath, "-test.v", "-test.timeout=50s", "-test.run", "^TestInPod$")
	t.Log(out)
	require.NoError(t, err)
	require.Contains(t, out, "--- PASS: TestInPod")

	// Without the wrapper the same container reaches what the containers of a Pod share.
	out, _ = kubectl(t, nil, "exec", name, "--container", "hands", "--", "env", "PROBE_OUTPUT=1", programPath, "probe", "reach", neighbour)
	for _, line := range ownOnly {
		what, kept := strings.CutSuffix(line, ": no")
		// The node's own filter may refuse io_uring too.
		if !kept || what == "io_uring" {
			continue
		}
		assert.Contains(t, out, what+": yes", "without the wrapper")
	}
}

// neighbour is the abstract socket of the plugin eyes, in the network that the Pod's containers share.
const neighbour = "@adam-wrapper-neighbour"

type object = map[string]any

// testPod is a Pod as that of deploy/pod.yaml, with this program in place of the image's.
func testPod(name, arch string) object {
	mount := func(volume, path string, readOnly bool) object {
		return object{"name": volume, "mountPath": path, "readOnly": readOnly}
	}
	closed := object{
		"allowPrivilegeEscalation": false, "readOnlyRootFilesystem": true, "capabilities": object{"drop": []string{"ALL"}},
	}
	container := func(name string, command []string, mounts ...object) object {
		return object{
			"name": name, "image": shellImage, "command": command, "securityContext": closed,
			"resources":    object{"requests": object{"cpu": "10m", "memory": "32Mi"}, "limits": object{"memory": "256Mi"}},
			"volumeMounts": append(mounts, mount("bin", filepath.Dir(programPath), name != "load")),
		}
	}
	var volumes []object
	for _, volume := range []string{"bin", "files", "launcher-tmp", "hands-wrapper", "hands-tmp", "eyes-wrapper", "eyes-tmp"} {
		volumes = append(volumes, object{"name": volume, "emptyDir": object{}})
	}
	// Each is a folder of one volume, which the launcher's container fills.
	files := func() []object {
		var out []object
		for name, path := range map[string]string{
			"keys": filepath.Dir(keyPath), "ca": filepath.Dir(caPath), "gateway": filepath.Dir(gatewayPath), "sockets": "/run/adam/sockets",
			"work": workPath, "read": readPath, "other": otherPath,
		} {
			out = append(out, object{"name": "files", "mountPath": path, "subPath": name})
		}
		return out
	}
	wrapper := func(plugin string, more ...string) []string {
		return append([]string{programPath, "wrapper", "--plugin", plugin, "--socket", launcherAt + "/launcher.sock"}, more...)
	}
	return object{
		"apiVersion": "v1", "kind": "Pod",
		"metadata": object{"name": name, "labels": object{"app.kubernetes.io/name": "adam-wrapper-test"}},
		"spec": object{
			"restartPolicy": "Always", "automountServiceAccountToken": false, "enableServiceLinks": false,
			"nodeSelector": object{"kubernetes.io/arch": arch},
			// It goes by itself when the test could not delete it.
			"activeDeadlineSeconds": 600,
			"securityContext": object{
				"runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532, "fsGroup": 65532,
				"seccompProfile": object{"type": "RuntimeDefault"},
			},
			"initContainers": []object{container("load", []string{
				"sh", "-c", "mkdir -p /files/keys /files/ca /files/gateway /files/sockets /files/work /files/read /files/other; " +
					"until test -e " + programPath + "; do sleep 0.2; done",
			}, mount("files", "/files", false))},
			"containers": []object{
				container("launcher", []string{programPath, "hold"}, mount("files", "/files", false), mount("launcher-tmp", "/tmp", false),
					mount("hands-wrapper", "/run/adam/wrappers/hands", false), mount("eyes-wrapper", "/run/adam/wrappers/eyes", false)),
				container("hands", wrapper("hands", "--key", "model="+keyPath, "--ca", caPath, "--gateway", gatewayPath), append(files(), mount("hands-wrapper", launcherAt, false), mount("hands-tmp", "/tmp", false))...),
				container("eyes", wrapper("eyes"), mount("eyes-wrapper", launcherAt, false), mount("eyes-tmp", "/tmp", false)),
			},
			"volumes": volumes,
		},
	}
}

// TestInPod is the launcher and the core of the Pod.
func TestInPod(t *testing.T) {
	if os.Getenv(inPod) == "" {
		t.Skip("TestCluster_PluginsOfOnePodAreKeptApart runs it in a Pod")
	}
	p := &pod{t: t, wrappers: "/run/adam/wrappers", files: "/files", ended: make(chan *launcherv1alpha1.PluginEnded, 8)}
	p.fill()
	p.startLauncher()

	order := p.order("share", neighbour)
	order.Plugin, order.Box = "eyes", &corev1alpha1.Box{}
	eyes, err := p.run(order)
	require.NoError(t, err)
	require.Equal(t, "ready", eyes.line())
	conn, err := net.Dial("unix", neighbour)
	require.NoError(t, err, "whoever has no wrapper reaches the socket of eyes")
	require.NoError(t, conn.Close())

	hands, err := p.run(p.order("reach", neighbour))
	require.NoError(t, err)
	assert.Equal(t, ownOnly, hands.rest())
	assert.EqualValues(t, 7, p.nextEnd().GetEnd().GetExitStatus())

	order = p.order("key")
	order.Key = "model"
	hands, err = p.run(order)
	require.NoError(t, err)
	assert.Equal(t, []string{"the-key <nil>"}, hands.rest())
	p.nextEnd()

	order = p.order("stubborn")
	hands, err = p.run(order)
	require.NoError(t, err)
	require.Equal(t, "ready", hands.line())
	ended := p.service.EndPlugin(&launcherv1alpha1.EndPlugin{Plugin: "hands", Instance: order.GetInstance(), GraceMs: 300})
	assert.EqualValues(t, 9, ended.GetEnd().GetSignal())
	assert.Empty(t, hands.rest())
	require.Len(t, p.service.Plugins(), 1, "eyes goes on")
}
