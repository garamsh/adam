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
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	corev1beta1 "github.com/garamsh/adam/sdk/go/contract/adam/core/v1beta1"
	launcherv1beta1 "github.com/garamsh/adam/sdk/go/contract/adam/launcher/v1beta1"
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
		out, err := kubectl(t, nil, "apply", "--dry-run=server", "--filename", filepath.Join("..", "..", "packaging", "deploy", name))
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
	makePod(t, nodesSide(name, arch))
	out, err := kubectl(t, nil, "wait", "--for=condition=Ready", "--timeout=180s", "pod/"+name+"-node")
	require.NoError(t, err, out)
	node, err := kubectl(t, nil, "get", "pod", name+"-node", "--output", "jsonpath={.spec.nodeName}")
	require.NoError(t, err, node)
	makePod(t, testPod(t, name, node))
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

	out, err = kubectl(t, nil, "exec", name, "--container", "launcher", "--", "env", inPod+"=1",
		programPath, "-test.v", "-test.timeout=50s", "-test.run", "^TestInPod$")
	t.Log(out)
	require.NoError(t, err)
	require.Contains(t, out, "--- PASS: TestInPod")

	// Without the wrapper the same container reaches what the containers of a Pod share.
	out, _ = kubectl(t, nil, "exec", name, "--container", "hands", "--", "env", "PROBE_OUTPUT=1", programPath, "probe", "reach", neighbour)
	for _, line := range ownOnly {
		what, kept := strings.CutSuffix(line, ": no")
		if !kept || slices.Contains(closedBefore, what) {
			continue
		}
		assert.Contains(t, out, what+": yes", "without the wrapper")
	}
}

// makePod makes a Pod that is deleted when the test ends.
func makePod(t *testing.T, pod object) {
	t.Helper()
	name := pod["metadata"].(object)["name"].(string)
	manifest, err := json.Marshal(pod)
	require.NoError(t, err)
	t.Cleanup(func() {
		cmd := exec.Command("kubectl", "--context", os.Getenv("ADAM_TEST_CONTEXT"), "--namespace", os.Getenv("ADAM_TEST_NAMESPACE"),
			"delete", "pod", name, "--ignore-not-found", "--grace-period=5", "--timeout=60s")
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Errorf("the Pod %s is left: %v: %s", name, err, out)
		}
	})
	out, err := kubectl(t, manifest, "create", "--filename", "-")
	require.NoError(t, err, out)
}

// gateways is where the node has the folder of each test's gateway.
const gateways = "/run/adam-wrapper-test"

// nodesSide is a Pod that does what the node's side does for the Pod name: it makes the folder of its
// gateway, for the group of its containers. It removes the folder when it ends.
func nodesSide(name, arch string) object {
	folder := "/gateways/" + name
	return object{
		"apiVersion": "v1", "kind": "Pod",
		"metadata": object{"name": name + "-node", "labels": object{"app.kubernetes.io/name": "adam-wrapper-test"}},
		"spec": object{
			"nodeSelector":                 object{"kubernetes.io/arch": arch},
			"activeDeadlineSeconds":        600,
			"automountServiceAccountToken": false,
			"containers": []object{{
				"name": "node", "image": shellImage,
				"command": []string{"sh", "-c", "trap 'rm -r " + folder + "; exit' TERM; mkdir " + folder + ".new && chown 0:65532 " + folder +
					".new && chmod 0770 " + folder + ".new && mv " + folder + ".new " + folder + " || exit; while :; do sleep 1 & wait $!; done"},
				"readinessProbe": object{"exec": object{"command": []string{"test", "-d", folder}}, "periodSeconds": 1},
				"volumeMounts":   []object{{"name": "gateways", "mountPath": "/gateways"}},
			}},
			"volumes": []object{{"name": "gateways", "hostPath": object{"path": gateways, "type": "DirectoryOrCreate"}}},
		},
	}
}

// neighbour is the abstract socket of the plugin eyes, in the network that the Pod's containers share.
const neighbour = "@adam-wrapper-neighbour"

// closedBefore is what the node's runtime or the Pod may have closed without the wrapper.
var closedBefore = []string{"io_uring", "clone into a namespace", "clone3", "unshare", "setns", "writing in a folder to read"}

// testPod is the Pod of packaging/deploy/pod.yaml with a second plugin container, and with this program in place of
// those of the image. All else that the example says of a container stays: its user, its rights, its limits
// and how the folders are mounted, and that of the gateway is a folder of the node.
func testPod(t *testing.T, name, node string) object {
	t.Helper()
	// The plugin of the example is hands here, and eyes is a copy without the key and the gateway.
	example, err := json.Marshal(examplePod(t))
	require.NoError(t, err)
	var pod object
	require.NoError(t, json.Unmarshal(bytes.ReplaceAll(example, []byte("brain"), []byte("hands")), &pod))
	pod["metadata"] = object{"name": name, "labels": object{"app.kubernetes.io/name": "adam-wrapper-test"}}
	spec := pod["spec"].(object)
	spec["nodeName"] = node
	// It goes by itself when the test could not delete it.
	spec["activeDeadlineSeconds"] = 600

	containers := objects(t, spec, "containers")
	core, launcher, hands := containers["core"], containers["launcher"], containers["hands"]
	require.Len(t, containers, 3)
	copied, err := json.Marshal(hands)
	require.NoError(t, err)
	var eyes object
	require.NoError(t, json.Unmarshal(bytes.ReplaceAll(copied, []byte("hands"), []byte("eyes")), &eyes))
	var own []any
	for _, mount := range eyes["volumeMounts"].([]any) {
		if volume := mount.(object)["name"]; volume == "eyes-wrapper" || volume == "eyes-tmp" {
			own = append(own, mount)
		}
	}
	require.Len(t, own, 2)
	eyes["volumeMounts"] = own
	// The kernel counts the processes of a user, so no two plugin containers have the same.
	eyes["securityContext"].(object)["runAsUser"] = 65531

	mount := func(container object, volume, path string, readOnly bool) {
		mounts, _ := container["volumeMounts"].([]any)
		container["volumeMounts"] = append(mounts, object{"name": volume, "mountPath": path, "readOnly": readOnly})
	}
	var volumes []any
	empty := func(name string) { volumes = append(volumes, object{"name": name, "emptyDir": object{}}) }
	for _, volume := range spec["volumes"].([]any) {
		switch volume := volume.(object); volume["name"] {
		case "hands-key":
			// The launcher's container fills it. In the example it comes from a secret.
			empty("hands-key")
		case "hands-gateway":
			volume["hostPath"].(object)["path"] = gateways + "/" + name
			volumes = append(volumes, volume)
		default:
			volumes = append(volumes, volume)
		}
	}
	for _, name := range []string{"bin", "eyes-wrapper", "eyes-tmp", "ca", "sockets", "work", "read", "other"} {
		empty(name)
	}
	spec["volumes"] = volumes
	mount(launcher, "eyes-wrapper", "/run/adam/wrappers/eyes", false)
	mount(launcher, "hands-key", "/files/keys", false)
	mount(launcher, "hands-gateway", "/files/gateway", false)
	for name, path := range map[string]string{
		"ca": filepath.Dir(caPath), "sockets": "/run/adam/sockets", "work": workPath, "read": readPath,
	} {
		mount(launcher, name, "/files/"+name, false)
		mount(hands, name, path, name != "work")
	}
	mount(launcher, "other", "/files/other", false)

	load := object{"name": "load", "securityContext": core["securityContext"], "resources": core["resources"], "command": []string{
		"sh", "-c", "until test -e " + programPath + "; do sleep 0.2; done",
	}}
	wrapper := func(plugin string, more ...string) []string {
		return append([]string{programPath, "wrapper", "--plugin", plugin, "--socket", launcherAt + "/launcher.sock"}, more...)
	}
	core["command"], launcher["command"] = []string{programPath, "hold"}, []string{programPath, "hold"}
	hands["command"] = wrapper("hands", "--key", "model="+keyPath, "--ca", caPath, "--gateway", gatewayPath)
	eyes["command"] = wrapper("eyes")
	all := []object{core, launcher, hands, eyes}
	for _, container := range append(all, load) {
		container["image"] = shellImage
		mount(container, "bin", filepath.Dir(programPath), container["name"] != "load")
	}
	spec["initContainers"], spec["containers"] = []object{load}, all
	return pod
}

// TestInPod is the launcher and the core of the Pod.
func TestInPod(t *testing.T) {
	if os.Getenv(inPod) == "" {
		t.Skip("TestCluster_PluginsOfOnePodAreKeptApart runs it in a Pod")
	}
	p := &pod{t: t, wrappers: "/run/adam/wrappers", files: "/files", ended: make(chan *launcherv1beta1.PluginEnded, 8)}
	p.fill()
	p.startLauncher()

	// Hands reaches all of its own but the file of its key, so a "no" of eyes is not for want of the thing.
	places := []string{
		"its gateway", "the socket of its spec", "a socket in its folder", "a socket in its /tmp",
		"the file of its key", "the folder it reads", "a file in its folder", "a file in its /tmp",
		"its processes",
	}
	order := p.order("offer")
	hands, err := p.run(order)
	require.NoError(t, err)
	for _, place := range places {
		want := place + ": yes"
		if place == "the file of its key" {
			want = place + ": no"
		}
		require.Equal(t, want, hands.line())
	}
	require.Equal(t, "ready", hands.line())
	seeking := p.order("seek")
	seeking.Plugin, seeking.Box = "eyes", &corev1beta1.Box{}
	eyes, err := p.run(seeking)
	require.NoError(t, err)
	var none []string
	for _, place := range places {
		none = append(none, place+": no")
	}
	assert.Equal(t, none, eyes.rest(), "eyes reaches what is of hands")
	p.nextEnd()
	p.service.EndPlugin(&launcherv1beta1.EndPlugin{Plugin: "hands", Instance: order.GetInstance()})

	order = p.order("share", neighbour)
	order.Plugin, order.Box = "eyes", &corev1beta1.Box{}
	eyes, err = p.run(order)
	require.NoError(t, err)
	require.Equal(t, "ready", eyes.line())
	conn, err := net.Dial("unix", neighbour)
	require.NoError(t, err, "whoever has no wrapper reaches the socket of eyes")
	require.NoError(t, conn.Close())

	hands, err = p.run(p.order("reach", neighbour))
	require.NoError(t, err)
	assert.Equal(t, ownOnly, hands.rest())
	assert.EqualValues(t, 7, p.nextEnd().GetEnd().GetExitStatus())

	hands, err = p.run(p.order("limit"))
	require.NoError(t, err)
	assert.Equal(t, []string{"at most 4096, and never more than 4096 <nil>", "raised: false"}, hands.rest(), "the Pod has users of its own")
	p.nextEnd()

	hands, err = p.run(p.order("room"))
	require.NoError(t, err)
	assert.Equal(t, []string{"<nil>"}, hands.rest(), "the processes of eyes count for eyes alone")
	p.nextEnd()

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
	ended := p.service.EndPlugin(&launcherv1beta1.EndPlugin{Plugin: "hands", Instance: order.GetInstance(), GraceMs: 300})
	assert.EqualValues(t, 9, ended.GetEnd().GetSignal())
	assert.Empty(t, hands.rest())
	require.Len(t, p.service.Plugins(), 1, "eyes goes on")
}
