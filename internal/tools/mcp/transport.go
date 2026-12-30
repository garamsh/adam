package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptrace"
	"net/url"
	"strings"
	"sync"
	"sync/atomic"
)

// sending is what became of the one request of a call.
type sending struct {
	mu     sync.Mutex
	tried  bool
	sent   bool
	status int
}

type sendingKey struct{}

func (s *sending) state() (sent bool, status int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.sent, s.status
}

// noted is what the transport saw of the last request, for what is said of an error: the library
// keeps neither the status nor the network's error in its own.
type noted struct {
	status  atomic.Int32
	network atomic.Pointer[net.OpError]
}

// notedKey is where it is noted.
type notedKey struct{}

var (
	errSecondSending = errors.New("a call is not sent twice")
	errTooLong       = errors.New("the response is too long")
)

// httpClient returns the client that every session uses: through the gateway, without following
// redirects, and with the key's header on requests to the server only.
func httpClient(config Config) (*http.Client, error) {
	address, err := url.Parse(config.URL)
	if err != nil || address.Host == "" || (address.Scheme != "http" && address.Scheme != "https") {
		return nil, errors.New("the server's url is not an http or https address")
	}
	if address.User != nil {
		return nil, errors.New("the server's url holds a user")
	}
	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.Proxy = nil
	if config.Gateway != "" {
		// The gateway is a Unix socket, so the proxy's host is never looked up.
		transport.Proxy = http.ProxyURL(&url.URL{Scheme: "http", Host: "gateway.invalid"})
		transport.DialContext = func(ctx context.Context, _, _ string) (net.Conn, error) {
			return (&net.Dialer{}).DialContext(ctx, "unix", config.Gateway)
		}
	}
	return &http.Client{
		Transport: &keyed{next: transport, host: address.Host, header: config.Header, value: config.Value},
		// A redirect would send a call again, and the key to another place.
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}, nil
}

// keyed adds the key's header and keeps note of what became of a call.
type keyed struct {
	next          http.RoundTripper
	host          string
	header, value string
}

// RoundTrip implements http.RoundTripper.
func (k *keyed) RoundTrip(request *http.Request) (*http.Response, error) {
	request = request.Clone(request.Context())
	if k.header != "" && request.URL.Host == k.host {
		request.Header.Set(k.header, k.value)
	}

	note, _ := request.Context().Value(sendingKey{}).(*sending)
	if note != nil && !isToolCall(request) {
		note = nil
	}
	if note != nil {
		note.mu.Lock()
		tried := note.tried
		note.tried = true
		note.mu.Unlock()
		if tried {
			return nil, errSecondSending
		}
		// From the moment there is a connection the request may have gone out.
		request = request.WithContext(httptrace.WithClientTrace(request.Context(), &httptrace.ClientTrace{
			GotConn: func(httptrace.GotConnInfo) {
				note.mu.Lock()
				defer note.mu.Unlock()
				note.sent = true
			},
		}))
	}

	response, err := k.next.RoundTrip(request)
	seen, _ := request.Context().Value(notedKey{}).(*noted)
	if seen != nil {
		var network *net.OpError
		errors.As(err, &network)
		seen.network.Store(network)
	}
	if err != nil {
		return nil, fmt.Errorf("send the request: %w", err)
	}
	if seen != nil {
		seen.status.Store(int32(response.StatusCode))
	}
	if note != nil {
		note.mu.Lock()
		note.status = response.StatusCode
		note.mu.Unlock()
	}
	// A stream of events is bounded event by event; any other body is bounded as a whole.
	if !strings.HasPrefix(response.Header.Get("Content-Type"), "text/event-stream") {
		response.Body = &limited{ReadCloser: response.Body, room: maxResponse}
	}
	return response, nil
}

func isToolCall(request *http.Request) bool {
	if request.Method != http.MethodPost || request.GetBody == nil {
		return false
	}
	body, err := request.GetBody()
	if err != nil {
		return false
	}
	defer body.Close()
	var message struct {
		Method string `json:"method"`
	}
	return json.NewDecoder(body).Decode(&message) == nil && message.Method == "tools/call"
}

// limited ends a response that is longer than is read.
type limited struct {
	io.ReadCloser
	room int
}

// Read implements io.Reader.
func (l *limited) Read(p []byte) (int, error) {
	if l.room <= 0 {
		return 0, errTooLong
	}
	n, err := l.ReadCloser.Read(p[:min(len(p), l.room)])
	l.room -= n
	return n, err
}

// watched follows the stream on which the server says what changed, under the newest specification:
// it calls opened when the server has taken it, and lose when it ends. No request waits for its answer
// when over has ended.
type watched struct {
	next         http.RoundTripper
	over         context.Context
	opened, lose func()
}

// RoundTrip implements http.RoundTripper.
func (w *watched) RoundTrip(request *http.Request) (*http.Response, error) {
	ctx, cancel := context.WithCancel(request.Context())
	answered := context.AfterFunc(w.over, cancel)
	response, err := w.next.RoundTrip(request.WithContext(ctx))
	answered()
	if err == nil && response.StatusCode == http.StatusOK && request.Header.Get("Mcp-Method") == "subscriptions/listen" {
		response.Body = &ending{ReadCloser: response.Body, lose: w.lose}
		w.opened()
	}
	return response, err
}

type ending struct {
	io.ReadCloser
	lose func()
}

// Read implements io.Reader.
func (e *ending) Read(p []byte) (int, error) {
	n, err := e.ReadCloser.Read(p)
	if err != nil {
		e.lose()
	}
	return n, err
}
