package tools_test

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"sync"
	"testing"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/tools"
	"github.com/garamsh/adam/internal/tools/mcp"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

const newest = "2026-07-28"

// fake is a tool server, built with the library's server side.
type fake struct {
	mcp  *sdk.Server
	url  string
	http *httptest.Server

	mu       sync.Mutex
	calls    int
	versions []string

	// wrap, when set, sees each request before the library does.
	wrap func(w http.ResponseWriter, r *http.Request, method string, next http.Handler)
	// speaks is the specification the server speaks; empty is the newest.
	speaks string
}

func newFake(t *testing.T, speaks string) *fake {
	t.Helper()
	f := &fake{speaks: speaks}
	f.mcp = sdk.NewServer(&sdk.Implementation{Name: "fake", Version: "1"}, nil)
	f.addTool("echo", func(_ context.Context, r *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		return text(string(r.Params.Arguments)), nil
	})
	handler := sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return f.mcp },
		&sdk.StreamableHTTPOptions{Stateless: speaks == ""})
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			return
		}
		var message map[string]any
		_ = json.Unmarshal(body, &message)
		method, _ := message["method"].(string)
		if f.speaks != "" {
			// An older server does not know the newest specification's first request.
			if method == "server/discover" {
				answer(w, message["id"], "error", map[string]any{"code": -32601, "message": "method not found"})
				return
			}
			if method == "initialize" {
				message["params"].(map[string]any)["protocolVersion"] = f.speaks
				body, _ = json.Marshal(message)
				r.ContentLength = int64(len(body))
			}
		}
		if method == "tools/call" {
			f.mu.Lock()
			f.versions = append(f.versions, r.Header.Get("Mcp-Protocol-Version"))
			f.mu.Unlock()
		}
		r.Body = io.NopCloser(bytes.NewReader(body))
		if f.wrap != nil {
			f.wrap(w, r, method, handler)
			return
		}
		handler.ServeHTTP(w, r)
	}))
	f.url, f.http = server.URL, server
	t.Cleanup(func() {
		server.CloseClientConnections()
		server.Close()
	})
	return f
}

func answer(w http.ResponseWriter, id any, field string, value any) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(map[string]any{"jsonrpc": "2.0", "id": id, field: value})
}

// addTool adds a tool that counts its calls.
func (f *fake) addTool(name string, run sdk.ToolHandler) {
	f.mcp.AddTool(&sdk.Tool{
		Name:        name,
		Description: "the tool " + name,
		InputSchema: map[string]any{"type": "object"},
		// The server's own hint is not believed.
		Annotations: &sdk.ToolAnnotations{ReadOnlyHint: true},
	}, func(ctx context.Context, r *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		f.mu.Lock()
		f.calls++
		f.mu.Unlock()
		return run(ctx, r)
	})
}

func (f *fake) count() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.calls
}

func text(s string) *sdk.CallToolResult {
	return &sdk.CallToolResult{Content: []sdk.Content{&sdk.TextContent{Text: s}}}
}

// joined is a Service that watches a server.
type joined struct {
	tools.Service
	updates chan tools.Update
}

func (j *joined) next(t *testing.T) tools.Update {
	t.Helper()
	select {
	case u := <-j.updates:
		return u
	case <-time.After(10 * time.Second):
		require.FailNow(t, "no update")
		return tools.Update{}
	}
}

func join(t *testing.T, config mcp.Config, options tools.Options, log io.Writer) *joined {
	t.Helper()
	if log == nil {
		log = io.Discard
	}
	logger := slog.New(slog.NewTextHandler(log, &slog.HandlerOptions{Level: slog.LevelDebug}))
	server, err := mcp.NewServer(config, logger)
	require.NoError(t, err)
	if options.RetryFirst == 0 {
		options.RetryFirst = 10 * time.Millisecond
		options.RetryMost = 50 * time.Millisecond
	}
	j := &joined{Service: tools.NewService(server, options, logger), updates: make(chan tools.Update, 100)}
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() {
		defer close(done)
		j.Watch(ctx, func(u tools.Update) { j.updates <- u })
	}()
	t.Cleanup(func() {
		cancel()
		<-done
	})
	return j
}

// reached joins a fake server and waits for its first list.
func reached(t *testing.T, f *fake, options tools.Options) *joined {
	t.Helper()
	j := join(t, mcp.Config{URL: f.url}, options, nil)
	require.True(t, j.next(t).Reachable)
	return j
}

func call(tool string) *toolsv1alpha1.Call {
	return &toolsv1alpha1.Call{Tool: tool, Arguments: `{"a":1}`}
}

func callEnd(t *testing.T, end *corev1alpha1.End) *toolsv1alpha1.CallEnd {
	t.Helper()
	require.Equal(t, corev1alpha1.Outcome_OUTCOME_DONE, end.GetOutcome(), end.GetMessage())
	detail := &toolsv1alpha1.CallEnd{}
	require.NoError(t, proto.Unmarshal(end.GetDetail(), detail))
	return detail
}

func failure(t *testing.T, end *corev1alpha1.End) *toolsv1alpha1.CallFailure {
	t.Helper()
	require.Equal(t, corev1alpha1.Outcome_OUTCOME_FAILED, end.GetOutcome(), end.GetMessage())
	assert.Equal(t, corev1alpha1.EndReason_END_REASON_KIND, end.GetReason())
	detail := &toolsv1alpha1.CallFailure{}
	require.NoError(t, proto.Unmarshal(end.GetDetail(), detail))
	return detail
}

// rawID returns the id of the request that wrap was given.
func rawID(r *http.Request) any {
	body, err := io.ReadAll(r.Body)
	if err != nil {
		return nil
	}
	var message map[string]any
	_ = json.Unmarshal(body, &message)
	return message["id"]
}
