package tools

import (
	"context"

	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

// Session is one open way to a tool server.
type Session interface {
	// Name returns the server's own name and version.
	Name() string
	// List returns the tools in the server's order, as long as they have room in MaxList, and how many
	// there are beyond those. A description is cut at MaxDescription. Tool.only_reads is not set.
	List(ctx context.Context) ([]*toolsv1alpha1.Tool, int, error)
	// Changed receives when the server says that its list changed.
	Changed() <-chan struct{}
	// Lost is closed when the session can no longer be used.
	Lost() <-chan struct{}
	// Call runs a tool once and returns the whole answer. It returns ErrNotSent when the request did
	// not leave, ErrNoTool, ErrArguments, ErrNoRight, ErrRefused or an AskedError when the tool did
	// not run, and any other error when it cannot be known whether it ran.
	Call(ctx context.Context, tool string, arguments []byte) (*toolsv1alpha1.CallEnd, error)
	// Close closes the session. It may wait for calls that run.
	Close() error
}
