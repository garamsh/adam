//go:build unix

package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/pkg/sdk/conformance"
)

// The `tools` suite of adam-conformance, against the built program and a fake tool server.
func TestThePluginPassesTheToolsSuite(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Minute)
	defer cancel()
	program := filepath.Join(t.TempDir(), "adam-tools")
	output, err := exec.CommandContext(ctx, "go", "build", "-o", program, ".").CombinedOutput()
	require.NoError(t, err, "%s", output)
	server := toolServer(t)

	// Each check has its own folder, which the path of the server's address names to the fake.
	conformance.Run(t, "tools", conformance.Subject{Program: program, Settings: map[string]string{"url": server + "{folder}"}})
}

// toolServer serves the four tools that the suite asks of a server and returns its address.
func toolServer(t *testing.T) string {
	t.Helper()
	handler := mcp.NewStreamableHTTPHandler(func(r *http.Request) *mcp.Server {
		folder := r.URL.Path
		server := mcp.NewServer(&mcp.Implementation{Name: "fake", Version: "1"}, nil)
		add := func(name, schema string, run func(ctx context.Context, arguments json.RawMessage) (string, bool, error)) {
			server.AddTool(&mcp.Tool{Name: name, InputSchema: json.RawMessage(schema)},
				func(ctx context.Context, request *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
					text, isError, err := run(ctx, request.Params.Arguments)
					if err != nil {
						return nil, err
					}
					return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: text}}, IsError: isError}, nil
				})
		}
		const object = `{"type":"object"}`
		add("echo", object, func(_ context.Context, arguments json.RawMessage) (string, bool, error) {
			return string(arguments), false, nil
		})
		add("count", object, func(context.Context, json.RawMessage) (string, bool, error) {
			lines, err := count(filepath.Join(folder, "counter"))
			return fmt.Sprint(lines), false, err
		})
		add("fail", object, func(context.Context, json.RawMessage) (string, bool, error) {
			return "it does not work", true, nil
		})
		add("slow", `{"type":"object","properties":{"ms":{"type":"integer"}},"required":["ms"]}`,
			func(ctx context.Context, arguments json.RawMessage) (string, bool, error) {
				var wanted struct {
					MS int `json:"ms"`
				}
				if err := json.Unmarshal(arguments, &wanted); err != nil {
					return "", false, err
				}
				select {
				case <-time.After(time.Duration(wanted.MS) * time.Millisecond):
					return "slept", false, nil
				case <-ctx.Done():
					return "", false, ctx.Err()
				}
			})
		return server
	}, nil)
	server := httptest.NewServer(handler)
	t.Cleanup(server.Close)
	return server.URL
}

// count adds a line to the file and returns how many it has.
func count(path string) (int, error) {
	file, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600)
	if err != nil {
		return 0, err
	}
	_, err = file.WriteString("call\n")
	if closed := file.Close(); err == nil {
		err = closed
	}
	if err != nil {
		return 0, err
	}
	data, err := os.ReadFile(path)
	return bytes.Count(data, []byte("\n")), err
}
