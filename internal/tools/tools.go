package tools

import (
	"errors"
	"time"

	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

// DefaultCallTimeout is how long a call waits for its answer unless the spec says otherwise.
const DefaultCallTimeout = 120 * time.Second

const (
	// MaxList is the most bytes a ToolList may have. A Session does not hold more of a server's list.
	MaxList = 8 << 20
	// MaxDescription is the most bytes of one tool's description, so that one tool does not take the
	// room of all the others. A Session cuts what is longer.
	MaxDescription = 64 << 10
	// maxAnswer is the most bytes the parts and the structured value of an answer may have together,
	// and what a server asked.
	maxAnswer = 8 << 20
)

var (
	// errLost says why a session that was open is given up.
	errLost = errors.New("the session is lost")
	// ErrNotSent says that a call did not leave the connection.
	ErrNotSent = errors.New("the call was not sent")
	// ErrNoTool says that the server has no such tool. It did not run.
	ErrNoTool = errors.New("the server has no such tool")
	// ErrArguments says that the server refused the arguments. The tool did not run.
	ErrArguments = errors.New("the server refused the arguments")
	// ErrNoRight says that the server refused the caller. The tool did not run.
	ErrNoRight = errors.New("the server refused the caller")
	// ErrRefused says that the server refused the request. The tool did not run.
	ErrRefused = errors.New("the server refused the request")
)

// AskedError says that the server stopped to ask for more input.
type AskedError struct {
	// Asked is what the server asked, as it came.
	Asked string
}

// Error implements error. What the server asked is not in it.
func (e *AskedError) Error() string { return "the server asked for more input" }

// SaidError carries the message of the error that the server answered to a call. The message is for
// the end of that call alone: it may hold any text, so Error leaves it out and no log holds it.
type SaidError struct {
	Said string
	Err  error
}

// Error implements error.
func (e *SaidError) Error() string { return e.Err.Error() }

// Unwrap returns what the error means for the call.
func (e *SaidError) Unwrap() error { return e.Err }

var (
	// ErrCancelled is the cause of the context of a call that was cancelled.
	ErrCancelled = errors.New("the call was cancelled")
	// ErrHalted is the cause of the context of a call that a halt stopped.
	ErrHalted = errors.New("the body was halted")
)

// Update is what the connection learns of its server.
type Update struct {
	// Reachable says whether the server is reached. When it is not, the other fields are empty and
	// the last list stays.
	Reachable bool
	// Server is the server's own name and version.
	Server string
	// List is the server's tools.
	List *toolsv1alpha1.ToolList
}
