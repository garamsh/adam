package wrapper_test

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"go.yaml.in/yaml/v3"
)

type object = map[string]any

// examplePod is the Pod of packaging/deploy/pod.yaml.
func examplePod(t *testing.T) object {
	t.Helper()
	content, err := os.ReadFile(filepath.Join("..", "..", "packaging", "deploy", "pod.yaml"))
	require.NoError(t, err)
	var pod object
	require.NoError(t, yaml.Unmarshal(content, &pod))
	return pod
}

// objects are the entries of a list of a manifest, by name.
func objects(t *testing.T, of object, field string) map[string]object {
	t.Helper()
	list, ok := of[field].([]any)
	require.True(t, ok, "no %s", field)
	out := map[string]object{}
	for _, entry := range list {
		one := entry.(object)
		out[one["name"].(string)] = one
	}
	require.Len(t, out, len(list))
	return out
}

func TestExamplePod_KeepsWhatHoldsThePluginsApart(t *testing.T) {
	t.Parallel()
	spec := examplePod(t)["spec"].(object)
	assert.Equal(t, false, spec["automountServiceAccountToken"])
	assert.Equal(t, false, spec["shareProcessNamespace"])
	assert.Equal(t, false, spec["hostUsers"], "the processes of a user are counted for this Pod alone")
	security := spec["securityContext"].(object)
	assert.Equal(t, true, security["runAsNonRoot"])
	assert.Equal(t, 65532, security["runAsUser"])
	assert.Equal(t, security["runAsGroup"], security["fsGroup"], "what the launcher writes is for the wrappers too")
	assert.Equal(t, object{"type": "RuntimeDefault"}, security["seccompProfile"])

	containers := objects(t, spec, "containers")
	users := map[string][]string{}
	for name, container := range containers {
		closed := object{
			"allowPrivilegeEscalation": false, "readOnlyRootFilesystem": true, "capabilities": object{"drop": []any{"ALL"}},
		}
		if name == "brain" {
			// So that its processes are counted for it alone.
			closed["runAsUser"] = 65533
		}
		assert.Equal(t, closed, container["securityContext"], name)
		resources := container["resources"].(object)
		assert.Contains(t, resources["requests"], "cpu", name)
		assert.Contains(t, resources["limits"], "memory", name)
		for volume, mount := range objects(t, container, "volumeMounts") {
			users[volume] = append(users[volume], name)
			if command := container["command"].([]any); strings.HasSuffix(command[0].(string), "/adam-wrapper") {
				assert.Equal(t, mount["mountPath"] != "/tmp", mount["readOnly"] == true, "%s in %s", volume, name)
			}
		}
	}
	require.Len(t, containers, 3)
	for volume, names := range users {
		want := map[string][]string{"body": {"core", "launcher"}, "brain-wrapper": {"launcher", "brain"}}[volume]
		if want == nil {
			want = []string{"brain"}
		}
		assert.ElementsMatch(t, want, names, volume)
	}
	assert.Equal(t, object{"medium": "Memory", "sizeLimit": "256Mi"}, objects(t, spec, "volumes")["brain-tmp"]["emptyDir"])
	assert.Equal(t, "512Mi", containers["brain"]["resources"].(object)["limits"].(object)["memory"])
}
