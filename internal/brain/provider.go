package brain

import (
	"context"
	"encoding/json"
	"time"
)

// Role is who a turn is from.
type Role string

const (
	// RoleUser is a turn that the brain wrote: inputs, results and notes.
	RoleUser Role = "user"
	// RoleAssistant is a turn of the model.
	RoleAssistant Role = "assistant"
)

// Turn is one turn of the conversation.
type Turn struct {
	Role Role `json:"role"`
	// Raw is the provider's answer as it came. It is sent back unchanged.
	Raw json.RawMessage `json:"raw,omitempty"`
	// Blocks are the parts of a turn that the brain wrote.
	Blocks []Block `json:"blocks,omitempty"`
	// Text and Calls say what Raw holds, for a summary, which sends old turns as plain text.
	Text  string `json:"text,omitempty"`
	Calls []Call `json:"calls,omitempty"`
}

// Block is one part of a turn that the brain wrote: a text, or the result of a call.
type Block struct {
	Text    string `json:"text,omitempty"`
	CallID  string `json:"call_id,omitempty"`
	IsError bool   `json:"is_error,omitempty"`
}

// ToolDef is a tool that the model may call.
type ToolDef struct {
	Name        string          `json:"name"`
	Description string          `json:"description"`
	Schema      json.RawMessage `json:"schema"`
}

// Request is one request to a model.
type Request struct {
	Model     string
	System    string
	Tools     []ToolDef
	Turns     []Turn
	MaxTokens int
	// Window is the model's window. An adapter uses it to tell a request that is too long.
	Window int
}

// Call is one tool call of an answer.
type Call struct {
	ID    string          `json:"id"`
	Name  string          `json:"name"`
	Input json.RawMessage `json:"input,omitempty"`
}

// StopKind is why an answer ended.
type StopKind int

const (
	// StopDone is a whole answer.
	StopDone StopKind = iota
	// StopCutOff is an answer cut off at the limit for its length.
	StopCutOff
	// StopRefused is a refusal of the model, or a stop by the provider's filter.
	StopRefused
)

// Usage is what one call used, as the provider counted it.
type Usage struct {
	Input      uint64 `json:"input,omitempty"`
	CacheWrite uint64 `json:"cache_write,omitempty"`
	CacheRead  uint64 `json:"cache_read,omitempty"`
	Output     uint64 `json:"output,omitempty"`
}

// Answer is a whole answer of a model.
type Answer struct {
	Raw   json.RawMessage
	Text  string
	Calls []Call
	Stop  StopKind
	Usage Usage
}

// FailureKind is what to do about a failed call.
type FailureKind int

const (
	// FailureRetry is worth asking again.
	FailureRetry FailureKind = iota
	// FailureUnreadable is an answer that cannot be taken. It is asked again only a few times,
	// since the same request tends to bring the same answer.
	FailureUnreadable
	// FailureRejected is not asked again. The task stops.
	FailureRejected
	// FailureKey is a key that the provider refused. The brain needs a person.
	FailureKey
	// FailureTooLong is a request that is too long for the model.
	FailureTooLong
	// FailureBlocked is an address that the box's gateway does not let the brain reach. The brain
	// needs a person.
	FailureBlocked
)

// Cause is why the model's API gives no answer, as far as the API tells it in a status, a type or a
// code. What it says in words is not a cause.
type Cause int

const (
	// CauseOther is what the API does not tell apart.
	CauseOther Cause = iota
	// CauseKey is a key that the API refused.
	CauseKey
	// CauseBalance is an account that has to be paid for first.
	CauseBalance
	// CauseLimit is a limit of use that was met.
	CauseLimit
)

// Failure is a failed call of a model's API. Its text is written and reported, so it holds no key and
// nothing that the provider said about one.
type Failure struct {
	Kind  FailureKind
	Cause Cause
	// RetryAfter is the time the API named. Zero: it named none.
	RetryAfter time.Duration
	Reason     string
}

func (f *Failure) Error() string { return f.Reason }

// Provider asks a model. The adapter of a provider implements it. It does not retry by itself.
type Provider interface {
	// Answer streams one answer and returns it whole. It calls alive each time the stream gives a
	// sign of life. A failed call returns a *Failure, and with it an Answer that holds the
	// usage the provider had counted by then.
	Answer(ctx context.Context, request Request, alive func()) (Answer, error)
}
