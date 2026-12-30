package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"slices"
	"strings"
	"sync"

	"github.com/modelcontextprotocol/go-sdk/jsonrpc"
	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/garamsh/adam/internal/tools"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

// The specifications a server may speak: 2026-07-28 and the two before it.
var versions = []string{"2026-07-28", "2025-11-25", "2025-06-18"}

const (
	// maxResponse is the most bytes of one response or one event that are read. What is larger than
	// the kind holds is cut after it was read.
	maxResponse = 64 << 20
	// maxPages is the most pages of one list.
	maxPages = 1000
	// maxName is the most bytes of the server's name and version that are kept. They are its own text.
	maxName = 1 << 10
)

// Config says where the server is and how it is reached.
type Config struct {
	// URL is the server's Streamable HTTP endpoint.
	URL string
	// Gateway is the path of the Unix socket of the box's HTTP proxy. Empty: the server is dialled.
	Gateway string
	// Header and Value are added to each request: the placeholder of the server's key in the value of
	// a header. Both empty: the server needs no key.
	Header, Value string
	// Version is the plugin's version.
	Version string
}

type server struct {
	config Config
	client *http.Client
	logger *slog.Logger
}

// NewServer returns the server that config names.
func NewServer(config Config, logger *slog.Logger) (tools.Server, error) {
	client, err := httpClient(config)
	if err != nil {
		return nil, err
	}
	return &server{config: config, client: client, logger: logger}, nil
}

// Connect opens a session.
func (s *server) Connect(ctx context.Context) (tools.Session, error) {
	session := &session{changed: make(chan struct{}, 1), lost: make(chan struct{})}
	client := sdk.NewClient(&sdk.Implementation{Name: "adam-tools", Version: s.config.Version}, &sdk.ClientOptions{
		// Nothing is offered to the server, and a call it wants more input for is not sent again.
		Capabilities:           &sdk.ClientCapabilities{},
		MultiRoundTrip:         &sdk.MultiRoundTripOptions{Disabled: true},
		ToolListChangedHandler: func(context.Context, *sdk.ToolListChangedRequest) { session.change() },
	})
	client.AddSendingMiddleware(listed)
	httpClient := *s.client
	over, end := context.WithCancel(context.Background())
	// A change before the stream was taken is not told on it, so the list is asked for once more.
	httpClient.Transport = &watched{next: s.client.Transport, over: over, opened: session.change, lose: session.lose}
	seen := &noted{}
	cs, err := connect(ctx, func() (*sdk.ClientSession, error) {
		return client.Connect(context.WithValue(ctx, notedKey{}, seen), &sdk.StreamableClientTransport{
			Endpoint:     s.config.URL,
			HTTPClient:   &httpClient,
			MaxEventSize: maxResponse,
		}, nil)
	})
	if err != nil {
		end()
		return nil, fmt.Errorf("connect to the tool server: %s", seen.explain(err))
	}
	session.cs = cs
	initialized := cs.InitializeResult()
	if !slices.Contains(versions, initialized.ProtocolVersion) {
		cs.Close()
		end()
		return nil, errors.New("the server speaks a specification that is not taken")
	}
	if info := initialized.ServerInfo; info != nil {
		session.name = start(info.Name+" "+info.Version, maxName)
	}
	go func() {
		err := cs.Wait()
		end()
		s.logger.Debug("the session ended", "error", seen.explain(err))
		session.lose()
	}()
	return session, nil
}

// connect opens a session and gives it up when ctx ends. The library does not: it waits for the server's
// answer about the stream of an older specification, and after an error for that to its goodbye.
func connect(ctx context.Context, open func() (*sdk.ClientSession, error)) (*sdk.ClientSession, error) {
	type opened struct {
		cs  *sdk.ClientSession
		err error
	}
	done := make(chan opened, 1)
	go func() {
		cs, err := open()
		done <- opened{cs, err}
	}()
	select {
	case o := <-done:
		return o.cs, o.err
	case <-ctx.Done():
		go func() {
			if o := <-done; o.err == nil {
				_ = o.cs.Close()
			}
		}()
		return nil, ctx.Err()
	}
}

type session struct {
	cs      *sdk.ClientSession
	name    string
	changed chan struct{}
	lost    chan struct{}
	once    sync.Once
}

func (s *session) lose() { s.once.Do(func() { close(s.lost) }) }

func (s *session) change() {
	select {
	case s.changed <- struct{}{}:
	default:
	}
}

// Name returns the server's own name and version.
func (s *session) Name() string { return s.name }

// Changed receives when the server says that its list changed.
func (s *session) Changed() <-chan struct{} { return s.changed }

// Lost is closed when the session can no longer be used.
func (s *session) Lost() <-chan struct{} { return s.lost }

// Close closes the session.
func (s *session) Close() error {
	if err := s.cs.Close(); err != nil {
		return fmt.Errorf("close the session: %s", said(err, 0))
	}
	return nil
}

// Call runs a tool once.
func (s *session) Call(ctx context.Context, tool string, arguments []byte) (*toolsv1alpha1.CallEnd, error) {
	sending := &sending{}
	// The library asks for the list during a call when the server says that a header did not match.
	ctx = context.WithValue(ctx, listingKey{}, &listing{})
	result, err := s.cs.CallTool(context.WithValue(ctx, sendingKey{}, sending),
		&sdk.CallToolParams{Name: tool, Arguments: json.RawMessage(arguments)})
	if err != nil {
		return nil, sending.translate(err)
	}
	if result.NeedsInput() {
		asked, err := json.Marshal(struct {
			InputRequests sdk.InputRequestMap `json:"inputRequests,omitempty"`
			RequestState  string              `json:"requestState,omitempty"`
		}{result.InputRequests, result.RequestState})
		if err != nil {
			return nil, &tools.AskedError{}
		}
		return nil, &tools.AskedError{Asked: string(asked)}
	}
	return callEnd(result)
}

// The messages of the errors that the library makes itself, under codes that a server may use too.
var ownMessages = []string{
	"unknown error", "server is closing", "client is closing", "connection is closing", "rejected by transport",
}

// withMessage adds to err the message of the JSON-RPC error that the server answered, if cause holds
// one. No other text of cause is taken: it may hold the server's address.
func withMessage(err, cause error) error {
	var wire *jsonrpc.Error
	if !errors.As(cause, &wire) || slices.Contains(ownMessages, wire.Message) {
		return err
	}
	return &tools.SaidError{Err: err, Said: wire.Message}
}

// translate says what an error means for whether the tool ran.
func (s *sending) translate(err error) error {
	sent, status := s.state()
	text := said(err, status)
	if !sent {
		return fmt.Errorf("%w: %s", tools.ErrNotSent, text)
	}
	return withMessage(meaning(err, status, text), err)
}

// meaning says it of a request that was sent, with text as what the log may hold of err.
func meaning(err error, status int, text string) error {
	if status == http.StatusUnauthorized || status == http.StatusForbidden {
		return fmt.Errorf("%w: %s", tools.ErrNoRight, text)
	}
	var wire *jsonrpc.Error
	if errors.As(err, &wire) {
		switch wire.Code {
		case jsonrpc.CodeInvalidParams:
			return fmt.Errorf("%w: %s", tools.ErrArguments, text)
		case jsonrpc.CodeMethodNotFound, jsonrpc.CodeInvalidRequest, jsonrpc.CodeParseError,
			sdk.CodeHeaderMismatch, sdk.CodeUnsupportedProtocolVersion:
			return fmt.Errorf("%w: %s", tools.ErrRefused, text)
		}
	}
	// A request that the server did not take ran nothing. A request that timed out may have been
	// read in part, so it is not one of these.
	if status >= 400 && status < 500 && status != http.StatusRequestTimeout {
		return fmt.Errorf("%w: %s", tools.ErrRefused, text)
	}
	return fmt.Errorf("the call was broken off: %s", text)
}

func callEnd(result *sdk.CallToolResult) (*toolsv1alpha1.CallEnd, error) {
	end := &toolsv1alpha1.CallEnd{IsError: result.IsError}
	for _, content := range result.Content {
		switch c := content.(type) {
		case *sdk.TextContent:
			end.Parts = append(end.Parts, text(c.Text))
		case *sdk.ImageContent:
			end.Parts = append(end.Parts, data(c.MIMEType, c.Data))
		case *sdk.AudioContent:
			end.Parts = append(end.Parts, data(c.MIMEType, c.Data))
		case *sdk.ResourceLink:
			end.Parts = append(end.Parts, &toolsv1alpha1.Part{What: &toolsv1alpha1.Part_Link{Link: c.URI}})
		case *sdk.EmbeddedResource:
			switch r := c.Resource; {
			case r == nil:
			case r.Blob != nil:
				end.Parts = append(end.Parts, data(r.MIMEType, r.Blob))
			default:
				end.Parts = append(end.Parts, text(r.Text))
			}
		}
	}
	if result.StructuredContent != nil {
		structured, err := json.Marshal(result.StructuredContent)
		if err != nil {
			return nil, fmt.Errorf("read the structured answer: %v", err)
		}
		end.Structured = string(structured)
	}
	return end, nil
}

func text(s string) *toolsv1alpha1.Part {
	return &toolsv1alpha1.Part{What: &toolsv1alpha1.Part_Text{Text: s}}
}

func data(mediaType string, bytes []byte) *toolsv1alpha1.Part {
	return &toolsv1alpha1.Part{What: &toolsv1alpha1.Part_Data{Data: &toolsv1alpha1.Data{MediaType: mediaType, Bytes: bytes}}}
}

// start returns the start of a text, at most size bytes and whole characters. A part that is cut off
// is a copy, so that the whole is not held by it.
func start(text string, size int) string {
	if len(text) <= size {
		return text
	}
	return strings.Clone(strings.ToValidUTF8(text[:size], ""))
}
