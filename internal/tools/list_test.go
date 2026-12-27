package tools_test

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"runtime"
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

type object = map[string]any

func listResult(cursor string, ttlMs int, listed ...object) object {
	result := object{"resultType": "complete", "tools": listed, "ttlMs": ttlMs, "cacheScope": "private"}
	if cursor != "" {
		result["nextCursor"] = cursor
	}
	return result
}

func tool(name string) object {
	return object{"name": name, "inputSchema": object{"type": "object"}}
}

// lists makes the fake answer each request for a page itself.
func (f *fake) lists(page func(cursor string) object) {
	f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
		if method != "tools/list" {
			next.ServeHTTP(w, r)
			return
		}
		var message object
		_ = json.NewDecoder(r.Body).Decode(&message)
		params, _ := message["params"].(object)
		cursor, _ := params["cursor"].(string)
		answer(w, message["id"], "result", page(cursor))
	}
}

func connect(t *testing.T, url string) tools.Session {
	t.Helper()
	server, err := mcp.NewServer(mcp.Config{URL: url}, slog.New(slog.NewTextHandler(io.Discard, nil)))
	require.NoError(t, err)
	session, err := server.Connect(t.Context())
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, session.Close()) })
	return session
}

func TestAListThatMayBeKeptIsAskedForAgain(t *testing.T) {
	f := newFake(t, "")
	var away atomic.Bool
	f.lists(func(string) object { return listResult("", 3_600_000, tool("echo")) })
	inner := f.wrap
	f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
		if away.Load() {
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}
		inner(w, r, method, next)
	}
	j := reached(t, f, tools.Options{Poll: 20 * time.Millisecond})

	away.Store(true)

	assert.False(t, j.next(t).Reachable)
}

// The library keeps the pages under two keys of the connection's own, which a server may name as its
// cursor.
func TestAPageUnderACursorOfTheConnectionIsAskedForAgain(t *testing.T) {
	f := newFake(t, "")
	var seconds atomic.Int32
	f.lists(func(cursor string) object {
		if cursor == "" {
			return listResult("\x00whole", 3_600_000, tool("first"))
		}
		return listResult("", 3_600_000, tool("second"+strings.Repeat("x", int(seconds.Add(1)))))
	})
	session := connect(t, f.url)
	_, _, err := session.List(t.Context())
	require.NoError(t, err)

	listed, _, err := session.List(t.Context())

	require.NoError(t, err)
	require.Len(t, listed, 2)
	assert.Equal(t, "secondxx", listed[1].GetName())
}

func TestNoMoreOfAListIsHeldThanTheKindHasRoomFor(t *testing.T) {
	f := newFake(t, "")
	// Six pages of one tool of 3 MiB each.
	large := object{"type": "object", "description": strings.Repeat("a", 3<<20)}
	f.lists(func(cursor string) object {
		next := cursor + "x"
		if len(next) == 6 {
			next = ""
		}
		return listResult(next, 0, object{"name": "tool" + cursor, "inputSchema": large})
	})

	listed, more, err := connect(t, f.url).List(t.Context())

	require.NoError(t, err)
	require.Len(t, listed, 2)
	assert.Equal(t, "toolx", listed[1].GetName())
	assert.Equal(t, 4, more)
}

func TestWhatIsNotCountedOfAToolIsNotHeld(t *testing.T) {
	const pages, size = 20, 1 << 20
	f := newFake(t, "")
	f.lists(func(cursor string) object {
		next := cursor + "x"
		if len(next) == pages {
			next = ""
		}
		long := strings.Repeat("a", size)
		return listResult(next, 0, object{
			"name": "tool" + cursor, "title": long, "description": long,
			"inputSchema":  object{"type": "object"},
			"outputSchema": object{"type": "object", "description": long},
		})
	})
	session := connect(t, f.url)
	before := heap()

	listed, _, err := session.List(t.Context())

	require.NoError(t, err)
	require.Len(t, listed, pages)
	listed = nil
	// The session still holds what the library keeps of the list: 20 cut descriptions of 64 KiB, not
	// the 60 MiB that came.
	assert.Less(t, heap()-before, int64(10<<20))
	runtime.KeepAlive(session)
}

// A schema of many small values takes many times its bytes once it is decoded.
func TestASchemaIsHeldAsTheBytesThatAreCounted(t *testing.T) {
	const pages, values = 4, 1 << 16
	f := newFake(t, "")
	empty := make([]any, values)
	for i := range empty {
		empty[i] = []any{}
	}
	f.lists(func(cursor string) object {
		next := cursor + "x"
		if len(next) == pages {
			next = ""
		}
		return listResult(next, 0, object{"name": "tool" + cursor, "inputSchema": object{"type": "object", "enum": empty}})
	})
	session := connect(t, f.url)
	before := heap()

	listed, _, err := session.List(t.Context())

	require.NoError(t, err)
	require.Len(t, listed, pages)
	listed = nil
	assert.Less(t, heap()-before, int64(4<<20))
	runtime.KeepAlive(session)
}

// The library reads the schema again at a call, to copy an argument into a header.
func TestAnArgumentThatTheSchemaNamesForAHeaderIsSentInIt(t *testing.T) {
	f := newFake(t, "")
	f.mcp.AddTool(&sdk.Tool{Name: "where", InputSchema: object{
		"type":       "object",
		"properties": object{"region": object{"type": "string", "x-mcp-header": "Region"}},
	}}, func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) { return text("here"), nil })
	var header atomic.Value
	f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
		if method == "tools/call" {
			header.Store(r.Header.Get("Mcp-Param-Region"))
		}
		next.ServeHTTP(w, r)
	}
	session := connect(t, f.url)
	_, _, err := session.List(t.Context())
	require.NoError(t, err)

	end, err := session.Call(t.Context(), "where", []byte(`{"region":"north"}`))

	require.NoError(t, err)
	assert.False(t, end.GetIsError(), end.GetParts())
	assert.Equal(t, "north", header.Load())
}

func heap() int64 {
	var stats runtime.MemStats
	runtime.GC()
	runtime.GC()
	runtime.ReadMemStats(&stats)
	return int64(stats.HeapAlloc)
}

func TestTheServersNameAndVersionAreCut(t *testing.T) {
	f := newFake(t, "")
	f.mcp = sdk.NewServer(&sdk.Implementation{Name: strings.Repeat("a", 1<<20), Version: "1"}, nil)

	assert.Len(t, connect(t, f.url).Name(), 1<<10)
}

func TestAToolThatAModelWouldRefuseDoesNotReachIt(t *testing.T) {
	f := newFake(t, "")
	f.lists(func(string) object {
		return listResult("", 0,
			object{"name": "bare", "description": strings.Repeat("a", tools.MaxDescription+1)},
			tool(""), tool("twice"), tool("twice"))
	})

	j := join(t, mcp.Config{URL: f.url}, tools.Options{}, nil)

	listed := j.next(t).List.GetTools()
	require.Len(t, listed, 2)
	assert.Equal(t, "bare", listed[0].GetName())
	assert.Equal(t, `{"type":"object"}`, listed[0].GetArgumentsSchema())
	assert.Len(t, listed[0].GetDescription(), tools.MaxDescription)
	assert.Equal(t, "twice", listed[1].GetName())
}

// chatty is a server that says without end that its list changed.
type chatty struct {
	lists   atomic.Int32
	changed chan struct{}
	// answer is what every call gets.
	answer *toolsv1alpha1.CallEnd
}

func (c *chatty) Connect(context.Context) (tools.Session, error) { return c, nil }
func (c *chatty) Name() string                                   { return "chatty" }
func (c *chatty) Changed() <-chan struct{}                       { return c.changed }
func (c *chatty) Lost() <-chan struct{}                          { return nil }
func (c *chatty) Close() error                                   { return nil }

func (c *chatty) List(context.Context) ([]*toolsv1alpha1.Tool, int, error) {
	c.lists.Add(1)
	if c.answer == nil {
		return nil, 0, nil
	}
	return []*toolsv1alpha1.Tool{{Name: "echo", ArgumentsSchema: `{"type":"object"}`}}, 0, nil
}

func (c *chatty) Call(context.Context, string, []byte) (*toolsv1alpha1.CallEnd, error) {
	return c.answer, nil
}

func TestAServerThatKeepsSayingItChangedIsNotAskedWithoutEnd(t *testing.T) {
	server := &chatty{changed: make(chan struct{})}
	close(server.changed)
	service := tools.NewService(server, tools.Options{ListGap: 100 * time.Millisecond}, slog.New(slog.NewTextHandler(io.Discard, nil)))
	ctx, cancel := context.WithTimeout(t.Context(), 450*time.Millisecond)
	defer cancel()

	service.Watch(ctx, func(tools.Update) {})

	assert.InDelta(t, 5, server.lists.Load(), 1)
}

type lockedLog struct {
	mu   sync.Mutex
	text strings.Builder
}

func (l *lockedLog) Write(p []byte) (int, error) {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.text.Write(p)
}

func TestTheLogKeepsNoneOfWhatAServerSaidAndNoQuery(t *testing.T) {
	f := newFake(t, "")
	f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
		if method != "tools/list" {
			next.ServeHTTP(w, r)
			return
		}
		answer(w, rawID(r), "error", object{"code": -32603, "message": "broken secret-in-the-text"})
	}
	log := &lockedLog{}

	j := join(t, mcp.Config{URL: f.url}, tools.Options{RetryFirst: time.Hour}, log)

	assert.False(t, j.next(t).Reachable)
	require.Eventually(t, func() bool {
		log.mu.Lock()
		defer log.mu.Unlock()
		return strings.Contains(log.text.String(), "not reached")
	}, 5*time.Second, 10*time.Millisecond)
	log.mu.Lock()
	defer log.mu.Unlock()
	assert.Contains(t, log.text.String(), "JSON-RPC error -32603")
	assert.NotContains(t, log.text.String(), "secret")
}

func TestTheLogOfAServerThatIsNotThereKeepsNoQuery(t *testing.T) {
	gone := httptest.NewServer(http.NotFoundHandler())
	gone.Close()
	log := &lockedLog{}

	j := join(t, mcp.Config{URL: gone.URL + "?key=secret-in-the-query"}, tools.Options{RetryFirst: time.Hour}, log)

	assert.False(t, j.next(t).Reachable)
	require.Eventually(t, func() bool {
		log.mu.Lock()
		defer log.mu.Unlock()
		return strings.Contains(log.text.String(), "not reached")
	}, 5*time.Second, 10*time.Millisecond)
	log.mu.Lock()
	defer log.mu.Unlock()
	assert.Contains(t, log.text.String(), "the network failed at dial")
	assert.NotContains(t, log.text.String(), "secret")
}
