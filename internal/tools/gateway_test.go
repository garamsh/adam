package tools_test

import (
	"bytes"
	"context"
	"io"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/tools"
	"github.com/garamsh/adam/internal/tools/mcp"
)

const realKey = "the-real-key-that-only-the-gateway-holds"

type seen struct {
	url     string
	headers http.Header
	body    []byte
}

type syncBuffer struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (s *syncBuffer) Write(p []byte) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.b.Write(p)
}

func (s *syncBuffer) String() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.b.String()
}

// gateway is an HTTP proxy on a Unix socket that puts the real key where the placeholder is, and
// keeps what it was sent.
func gateway(t *testing.T, to string) (path string, requests func() []seen) {
	t.Helper()
	// A socket's path is short.
	dir, err := os.MkdirTemp("", "gw")
	require.NoError(t, err)
	t.Cleanup(func() { os.RemoveAll(dir) })
	path = filepath.Join(dir, "s")
	listener, err := net.Listen("unix", path)
	require.NoError(t, err)
	target, err := url.Parse(to)
	require.NoError(t, err)

	var mu sync.Mutex
	var all []seen
	forward := &httputil.ReverseProxy{FlushInterval: -1, Rewrite: func(r *httputil.ProxyRequest) {
		r.Out.URL.Scheme, r.Out.URL.Host, r.Out.Host = target.Scheme, target.Host, target.Host
		r.Out.Header.Set("Authorization", strings.ReplaceAll(r.Out.Header.Get("Authorization"), placeholder, realKey))
	}}
	server := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			return
		}
		mu.Lock()
		all = append(all, seen{url: r.RequestURI, headers: r.Header.Clone(), body: body})
		mu.Unlock()
		r.Body = io.NopCloser(bytes.NewReader(body))
		forward.ServeHTTP(w, r)
	})}
	go server.Serve(listener)
	t.Cleanup(func() { server.Close() })
	return path, func() []seen {
		mu.Lock()
		defer mu.Unlock()
		return append([]seen(nil), all...)
	}
}

func TestOnlyThePlaceholderLeavesTheConnection(t *testing.T) {
	for _, tt := range specifications {
		t.Run(tt.name, func(t *testing.T) {
			f := newFake(t, tt.speaks)
			f.wrap = func(w http.ResponseWriter, r *http.Request, _ string, next http.Handler) {
				if r.Header.Get("Authorization") != "Bearer "+realKey {
					w.WriteHeader(http.StatusUnauthorized)
					return
				}
				next.ServeHTTP(w, r)
			}
			path, requests := gateway(t, f.url)
			settings, err := tools.ReadSettings(startInfo(t, map[string]any{
				"url": "http://tools.example.com/mcp", "key": map[string]any{"secret": "server"},
			}))
			require.NoError(t, err)
			log := &syncBuffer{}
			j := join(t, mcp.Config{URL: settings.URL, Gateway: path, Header: settings.Header, Value: settings.Value}, tools.Options{}, log)
			require.True(t, j.next(t).Reachable)

			end := j.Call(context.Background(), call("echo"))

			callEnd(t, end)
			sent := requests()
			require.NotEmpty(t, sent)
			for _, request := range sent {
				assert.Equal(t, "Bearer "+placeholder, request.headers.Get("Authorization"))
				assert.Equal(t, "http://tools.example.com/mcp", request.url)
				assert.NotContains(t, string(request.body), placeholder)
				request.headers.Del("Authorization")
				for name, values := range request.headers {
					assert.NotContains(t, strings.Join(values, " "), placeholder, name)
				}
			}
			recorded, err := proto.Marshal(end)
			require.NoError(t, err)
			assert.NotContains(t, string(recorded), realKey)
			assert.NotContains(t, log.String(), realKey)
			assert.NotContains(t, log.String(), placeholder)
		})
	}
}

func TestARedirectDoesNotTakeTheKeyElsewhere(t *testing.T) {
	var mu sync.Mutex
	elsewhere, redirected := 0, 0
	other := http.HandlerFunc(func(http.ResponseWriter, *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		elsewhere++
	})
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	require.NoError(t, err)
	server := &http.Server{Handler: other}
	go server.Serve(listener)
	t.Cleanup(func() { server.Close() })
	// Every request is sent on, so that opening a session meets it first.
	f := newFake(t, "")
	f.wrap = func(w http.ResponseWriter, r *http.Request, _ string, _ http.Handler) {
		mu.Lock()
		redirected++
		mu.Unlock()
		http.Redirect(w, r, "http://"+listener.Addr().String()+"/", http.StatusTemporaryRedirect)
	}
	j := join(t, mcp.Config{URL: f.url, Header: "X-Api-Key", Value: placeholder}, tools.Options{}, nil)

	require.False(t, j.next(t).Reachable)

	mu.Lock()
	defer mu.Unlock()
	assert.Positive(t, redirected, "the redirect was given")
	assert.Zero(t, elsewhere)
}
