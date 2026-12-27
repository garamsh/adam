package tools_test

import (
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/types/known/structpb"

	"github.com/garamsh/adam/internal/tools"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

const placeholder = "placeholder-0123456789"

func startInfo(t *testing.T, settings map[string]any) *pluginv1alpha1.StartInfo {
	t.Helper()
	s, err := structpb.NewStruct(settings)
	require.NoError(t, err)
	return &pluginv1alpha1.StartInfo{
		Settings:  s,
		Endpoints: []*pluginv1alpha1.Endpoint{{Name: "gateway", Path: "/run/gateway.sock"}},
		Secrets:   []*corev1alpha1.Secret{{Name: "server", Hosts: []string{"tools.example.com:443"}, Placeholder: placeholder}},
	}
}

func TestReadSettings(t *testing.T) {
	got, err := tools.ReadSettings(startInfo(t, map[string]any{
		"url": "https://tools.example.com/mcp", "call_timeout_ms": 5000, "only_reads": []any{"look"},
		"key": map[string]any{"secret": "server"},
	}))

	require.NoError(t, err)
	assert.Equal(t, tools.Settings{
		URL: "https://tools.example.com/mcp", Gateway: "/run/gateway.sock",
		Header: "Authorization", Value: "Bearer " + placeholder,
		CallTimeout: 5 * time.Second, OnlyReads: []string{"look"},
	}, got)
}

func TestReadSettingsRefuses(t *testing.T) {
	const url = "https://tools.example.com/mcp"
	key := map[string]any{"secret": "server"}
	tests := []struct {
		name     string
		settings map[string]any
	}{
		{"no url", map[string]any{}},
		{"a url that is not http", map[string]any{"url": "file:///x"}},
		{"a setting it does not know", map[string]any{"url": url, "urls": url}},
		{"a timeout of nothing", map[string]any{"url": url, "call_timeout_ms": 0}},
		{"names that are no list", map[string]any{"url": url, "only_reads": "look"}},
		{"a secret the box has not", map[string]any{"url": url, "key": map[string]any{"secret": "other"}}},
		{"a host the secret is not for", map[string]any{"url": "https://other.example.com/mcp", "key": key}},
		{"a port the secret is not for", map[string]any{"url": "https://tools.example.com:8443/mcp", "key": key}},
	}
	// The control: what the cases below change one thing of is taken.
	_, err := tools.ReadSettings(startInfo(t, map[string]any{"url": url, "key": key}))
	require.NoError(t, err)
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			_, err := tools.ReadSettings(startInfo(t, tt.settings))

			require.Error(t, err)
			assert.NotContains(t, err.Error(), placeholder)
		})
	}
}
