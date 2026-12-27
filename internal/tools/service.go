package tools

import (
	"context"
	"log/slog"
	"sync"
	"time"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

// Service is what a connection does with its tool server.
type Service interface {
	// Watch keeps the server reached and reports what changes, until ctx ends. It reports from its
	// own goroutine.
	Watch(ctx context.Context, report func(Update))
	// Call sends one call to the server, at most once, and returns its end. To cancel or halt it,
	// cancel ctx with ErrCancelled or ErrHalted as the cause.
	Call(ctx context.Context, call *toolsv1alpha1.Call) *corev1alpha1.End
}

// Options are what the spec says and how often the server is looked at.
type Options struct {
	// CallTimeout is how long a call waits for its answer.
	CallTimeout time.Duration
	// OnlyReads names the tools that the spec says only read.
	OnlyReads []string
	// Poll is how often the list is asked for, whether or not the server said that it changed.
	Poll time.Duration
	// ListGap is the least time between two requests for the list that the server's word of a change
	// brings.
	ListGap time.Duration
	// RetryFirst is the first delay before an unreachable server is tried again.
	RetryFirst time.Duration
	// RetryMost is the longest delay.
	RetryMost time.Duration
}

type service struct {
	server    Server
	options   Options
	onlyReads map[string]bool
	logger    *slog.Logger

	mu      sync.Mutex
	session Session
	names   map[string]bool
	leftOut uint32
}

// NewService returns a Service for one server. A zero option takes its default.
func NewService(server Server, options Options, logger *slog.Logger) Service {
	if options.CallTimeout <= 0 {
		options.CallTimeout = DefaultCallTimeout
	}
	if options.Poll <= 0 {
		options.Poll = 30 * time.Second
	}
	if options.ListGap <= 0 {
		options.ListGap = time.Second
	}
	if options.RetryFirst <= 0 {
		options.RetryFirst = time.Second
	}
	if options.RetryMost <= 0 {
		options.RetryMost = time.Minute
	}
	onlyReads := map[string]bool{}
	for _, name := range options.OnlyReads {
		onlyReads[name] = true
	}
	return &service{server: server, options: options, onlyReads: onlyReads, logger: logger}
}
