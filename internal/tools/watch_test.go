package tools_test

import (
	"context"
	"log/slog"
	"net/http"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/tools"
	"github.com/garamsh/adam/internal/tools/mcp"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

var specifications = []struct{ name, speaks string }{
	{newest, ""},
	{"2025-11-25", "2025-11-25"},
	{"2025-06-18", "2025-06-18"},
}

func TestEachSpecificationListsAndCalls(t *testing.T) {
	for _, tt := range specifications {
		t.Run(tt.name, func(t *testing.T) {
			f := newFake(t, tt.speaks)
			j := join(t, mcp.Config{URL: f.url}, tools.Options{}, nil)

			update := j.next(t)

			require.True(t, update.Reachable)
			assert.Equal(t, "fake 1", update.Server)
			require.Len(t, update.List.GetTools(), 1)
			assert.Equal(t, "echo", update.List.GetTools()[0].GetName())
			assert.JSONEq(t, `{"type":"object"}`, update.List.GetTools()[0].GetArgumentsSchema())
			end := callEnd(t, j.Call(context.Background(), call("echo")))
			require.Len(t, end.GetParts(), 1)
			assert.JSONEq(t, `{"a":1}`, end.GetParts()[0].GetText())
			assert.Equal(t, []string{tt.name}, f.versions)
			assert.Equal(t, 1, f.count())
		})
	}
}

func TestAnOlderSpecificationThanTheThreeIsNotTaken(t *testing.T) {
	older := join(t, mcp.Config{URL: newFake(t, "2025-03-26").url}, tools.Options{}, nil)
	// The control: the same server one specification later.
	taken := join(t, mcp.Config{URL: newFake(t, "2025-06-18").url}, tools.Options{}, nil)

	assert.False(t, older.next(t).Reachable)
	assert.True(t, taken.next(t).Reachable)
}

func TestAChangeOfTheListIsReported(t *testing.T) {
	for _, tt := range specifications {
		t.Run(tt.name, func(t *testing.T) {
			f := newFake(t, tt.speaks)
			// The poll is far off, so only the server's notice can bring the change.
			j := reached(t, f, tools.Options{Poll: time.Hour})

			f.addTool("add", func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) { return text(""), nil })

			list := j.next(t).List.GetTools()
			require.Len(t, list, 2)
			assert.Equal(t, "add", list[0].GetName(), "sorted by name")
		})
	}
}

func TestAChangeBeforeTheServerTookTheStreamIsSeen(t *testing.T) {
	f := newFake(t, "")
	listed := make(chan struct{})
	f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
		if method == "subscriptions/listen" {
			select {
			case <-listed:
			case <-r.Context().Done():
				return
			}
			f.addTool("add", func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) { return text(""), nil })
			// The notice of the change goes out while nobody listens yet.
			time.Sleep(100 * time.Millisecond)
		}
		next.ServeHTTP(w, r)
	}
	j := reached(t, f, tools.Options{Poll: time.Hour})

	close(listed)

	assert.Len(t, j.next(t).List.GetTools(), 2)
}

func TestOnlyTheSpecSaysThatAToolOnlyReads(t *testing.T) {
	f := newFake(t, "")
	f.addTool("look", func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) { return text(""), nil })
	j := join(t, mcp.Config{URL: f.url}, tools.Options{OnlyReads: []string{"look"}}, nil)

	list := j.next(t).List.GetTools()

	require.Len(t, list, 2)
	assert.False(t, list[0].GetOnlyReads(), "echo, though the server hints that it only reads")
	assert.True(t, list[1].GetOnlyReads())
}

func TestAListWithoutRoomLeavesOutItsEnd(t *testing.T) {
	f := newFake(t, "")
	for _, name := range []string{"f1", "f2", "f3"} {
		f.mcp.AddTool(&sdk.Tool{Name: name, InputSchema: map[string]any{"type": "object", "description": strings.Repeat("x", 3<<20)}},
			func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) { return text(""), nil })
	}
	j := join(t, mcp.Config{URL: f.url}, tools.Options{}, nil)

	list := j.next(t).List

	assert.Positive(t, list.GetLeftOut())
	assert.Equal(t, 4, len(list.GetTools())+int(list.GetLeftOut()))
}

func TestAServerThatGoesAwayIsTriedAgain(t *testing.T) {
	f := newFake(t, "")
	var away bool
	f.wrap = func(w http.ResponseWriter, r *http.Request, _ string, next http.Handler) {
		f.mu.Lock()
		gone := away
		f.mu.Unlock()
		if gone {
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}
		next.ServeHTTP(w, r)
	}
	set := func(v bool) {
		f.mu.Lock()
		defer f.mu.Unlock()
		away = v
	}
	j := reached(t, f, tools.Options{Poll: 20 * time.Millisecond})

	set(true)

	assert.False(t, j.next(t).Reachable)
	end := j.Call(context.Background(), call("echo"))
	assert.Equal(t, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_UNSPECIFIED, failure(t, end).GetReason())
	set(false)
	back := j.next(t)
	assert.True(t, back.Reachable)
	assert.Len(t, back.List.GetTools(), 1)
}

func TestAWatchThatIsToldToEndDoesNotWaitForAServerThatDoesNotAnswer(t *testing.T) {
	// What the library asks an older server while it opens a session.
	for _, silent := range []string{"initialize", http.MethodGet, "notifications/initialized", "tools/list"} {
		t.Run(silent, func(t *testing.T) {
			f := newFake(t, "2025-11-25")
			asked := make(chan struct{})
			var once sync.Once
			var quiet atomic.Bool
			f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
				if method != silent && r.Method != silent && !quiet.Load() {
					next.ServeHTTP(w, r)
					return
				}
				// From here on it answers nothing, not even the goodbye.
				quiet.Store(true)
				once.Do(func() { close(asked) })
				<-r.Context().Done()
			}
			server, err := mcp.NewServer(mcp.Config{URL: f.url}, slog.New(slog.DiscardHandler))
			require.NoError(t, err)
			ctx, cancel := context.WithCancel(t.Context())
			ended := make(chan struct{})
			go func() {
				defer close(ended)
				tools.NewService(server, tools.Options{}, slog.New(slog.DiscardHandler)).Watch(ctx, func(tools.Update) {})
			}()
			<-asked

			cancel()

			select {
			case <-ended:
			case <-time.After(3 * time.Second):
				assert.Fail(t, "it still waits")
			}
		})
	}
}
