package tools_test

import (
	"context"
	"io"
	"net/http"
	"strings"
	"testing"
	"time"
	"unicode/utf8"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/tools"
	"github.com/garamsh/adam/internal/tools/mcp"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

func TestAnErrorOfTheToolIsAnAnswer(t *testing.T) {
	f := newFake(t, "")
	f.addTool("bad", func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		return &sdk.CallToolResult{
			IsError:           true,
			Content:           []sdk.Content{&sdk.ImageContent{MIMEType: "image/png", Data: []byte{1, 2}}, &sdk.ResourceLink{URI: "https://example.com/x", Name: "x"}},
			StructuredContent: map[string]any{"n": 12345678901234567},
		}, nil
	})
	j := reached(t, f, tools.Options{})

	end := callEnd(t, j.Call(context.Background(), call("bad")))

	assert.True(t, end.GetIsError())
	require.Len(t, end.GetParts(), 2)
	assert.Equal(t, "image/png", end.GetParts()[0].GetData().GetMediaType())
	assert.Equal(t, []byte{1, 2}, end.GetParts()[0].GetData().GetBytes())
	assert.Equal(t, "https://example.com/x", end.GetParts()[1].GetLink())
	assert.Equal(t, `{"n":12345678901234567}`, end.GetStructured())
}

func TestAResultThatIsTooLargeIsCut(t *testing.T) {
	for _, tt := range specifications {
		t.Run(tt.name, func(t *testing.T) {
			f := newFake(t, tt.speaks)
			f.addTool("big", func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
				result := text(strings.Repeat("가", 3<<20))
				result.StructuredContent = map[string]any{"a": 1}
				return result, nil
			})
			j := reached(t, f, tools.Options{})

			got := j.Call(context.Background(), call("big"))

			assert.LessOrEqual(t, len(got.GetDetail()), 9<<20)
			end := callEnd(t, got)
			kept := end.GetParts()[0].GetText()
			// The part's encoding takes a few of the 8 MiB, and no character is cut in two.
			assert.Equal(t, strings.Repeat("가", len(kept)/3), kept, "whole characters")
			assert.InDelta(t, 8<<20, len(kept), 16)
			assert.Empty(t, end.GetStructured())
			assert.Equal(t, uint64(9<<20-len(kept)+len(`{"a":1}`)), end.GetDroppedBytes())
		})
	}
}

// hang adds a tool that never answers and says when it started and when the server was told to stop.
// Under the newest specification the telling is that the stream of the call is closed, which the
// library's server does not pass on to the tool; under the older ones it is a notice.
func hang(t *testing.T, f *fake) (started, stopped chan struct{}) {
	t.Helper()
	started, stopped = make(chan struct{}, 10), make(chan struct{}, 10)
	release := make(chan struct{})
	t.Cleanup(func() { close(release) })
	f.addTool("hang", func(ctx context.Context, _ *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		started <- struct{}{}
		select {
		case <-ctx.Done():
			stopped <- struct{}{}
		case <-release:
		}
		return text(""), nil
	})
	if f.speaks == "" {
		f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
			if method == "tools/call" {
				defer context.AfterFunc(r.Context(), func() {
					select {
					case <-release:
					default:
						stopped <- struct{}{}
					}
				})()
			}
			next.ServeHTTP(w, r)
		}
	}
	return started, stopped
}

func wait[T any](t *testing.T, from <-chan T) T {
	t.Helper()
	select {
	case v := <-from:
		return v
	case <-time.After(10 * time.Second):
		require.FailNow(t, "nothing came")
		var zero T
		return zero
	}
}

func TestABrokenStreamEndsUncertainAndIsNotSentAgain(t *testing.T) {
	for _, tt := range specifications {
		t.Run(tt.name, func(t *testing.T) {
			f := newFake(t, tt.speaks)
			// The stream of the answer starts and is then cut.
			f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
				if method != "tools/call" {
					next.ServeHTTP(w, r)
					return
				}
				f.mu.Lock()
				f.calls++
				f.mu.Unlock()
				w.Header().Set("Content-Type", "text/event-stream")
				w.WriteHeader(http.StatusOK)
				_, _ = io.WriteString(w, ": the tool runs\n\n")
				_ = http.NewResponseController(w).Flush()
				panic(http.ErrAbortHandler)
			}
			j := reached(t, f, tools.Options{})

			end := j.Call(context.Background(), call("echo"))

			assert.Equal(t, corev1alpha1.Outcome_OUTCOME_UNCERTAIN, end.GetOutcome(), end.GetMessage())
			assert.Equal(t, corev1alpha1.EndReason_END_REASON_UNKNOWN, end.GetReason())
			assert.Equal(t, 1, f.count())
		})
	}
}

func TestNoAnswerInTimeEndsUncertain(t *testing.T) {
	for _, tt := range specifications {
		t.Run(tt.name, func(t *testing.T) {
			f := newFake(t, tt.speaks)
			_, stopped := hang(t, f)
			j := reached(t, f, tools.Options{CallTimeout: 500 * time.Millisecond})

			end := j.Call(context.Background(), call("hang"))

			assert.Equal(t, corev1alpha1.Outcome_OUTCOME_UNCERTAIN, end.GetOutcome(), end.GetMessage())
			assert.Equal(t, corev1alpha1.EndReason_END_REASON_TIMEOUT, end.GetReason())
			wait(t, stopped)
			assert.Equal(t, 1, f.count())
		})
	}
}

func TestACallThatIsStopped(t *testing.T) {
	tests := []struct {
		name   string
		cause  error
		reason corev1alpha1.EndReason
	}{
		{"cancel", tools.ErrCancelled, corev1alpha1.EndReason_END_REASON_CANCEL},
		{"halt", tools.ErrHalted, corev1alpha1.EndReason_END_REASON_HALT},
	}
	for _, tt := range tests {
		t.Run(tt.name+" after it left", func(t *testing.T) {
			f := newFake(t, "")
			started, stopped := hang(t, f)
			j := reached(t, f, tools.Options{})
			ctx, cancel := context.WithCancelCause(context.Background())
			ended := make(chan *corev1alpha1.End, 1)
			go func() { ended <- j.Call(ctx, call("hang")) }()
			wait(t, started)

			cancel(tt.cause)

			end := wait(t, ended)
			assert.Equal(t, corev1alpha1.Outcome_OUTCOME_UNCERTAIN, end.GetOutcome())
			assert.Equal(t, tt.reason, end.GetReason())
			wait(t, stopped)
			assert.Equal(t, 1, f.count())
		})
		t.Run(tt.name+" before it left", func(t *testing.T) {
			f := newFake(t, "")
			j := reached(t, f, tools.Options{})
			ctx, cancel := context.WithCancelCause(context.Background())
			cancel(tt.cause)

			end := j.Call(ctx, call("echo"))

			assert.Equal(t, corev1alpha1.Outcome_OUTCOME_CANCELLED, end.GetOutcome())
			assert.Equal(t, tt.reason, end.GetReason())
			assert.Zero(t, f.count())
		})
	}
}

func TestARequestForInputFailsTheCall(t *testing.T) {
	f := newFake(t, "")
	f.addTool("ask", func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		return text(""), nil
	})
	f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
		if method != "tools/call" {
			next.ServeHTTP(w, r)
			return
		}
		f.mu.Lock()
		f.calls++
		f.mu.Unlock()
		answer(w, rawID(r), "result", map[string]any{
			"resultType":    "input_required",
			"inputRequests": map[string]any{"name": map[string]any{"method": "elicitation/create", "params": map[string]any{"message": "who?", "requestedSchema": map[string]any{"type": "object"}}}},
			"requestState":  "s1",
		})
	}
	j := reached(t, f, tools.Options{})

	got := failure(t, j.Call(context.Background(), call("ask")))

	assert.Equal(t, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ASKED, got.GetReason())
	assert.Contains(t, got.GetAsked(), "who?")
	assert.Contains(t, got.GetAsked(), "s1")
	assert.Equal(t, 1, f.count(), "not sent again")
}

func TestWhatTheServerRefuses(t *testing.T) {
	respond := func(status int) func(http.ResponseWriter, *http.Request) {
		return func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(status) }
	}
	rpc := func(code int) func(http.ResponseWriter, *http.Request) {
		return func(w http.ResponseWriter, r *http.Request) {
			answer(w, rawID(r), "error", map[string]any{"code": code, "message": "no"})
		}
	}
	failed := corev1alpha1.Outcome_OUTCOME_FAILED
	uncertain := corev1alpha1.Outcome_OUTCOME_UNCERTAIN
	tests := []struct {
		name    string
		respond func(http.ResponseWriter, *http.Request)
		outcome corev1alpha1.Outcome
		reason  toolsv1alpha1.CallFailureReason
	}{
		{"invalid params", rpc(-32602), failed, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS},
		{"method not found", rpc(-32601), failed, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_UNSPECIFIED},
		{"unauthorized", respond(401), failed, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_NO_RIGHT},
		{"forbidden", respond(403), failed, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_NO_RIGHT},
		{"too many requests", respond(429), failed, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_UNSPECIFIED},
		// The controls: after these the tool may have run.
		{"internal error", rpc(-32603), uncertain, 0},
		{"server error", respond(500), uncertain, 0},
		{"bad gateway", respond(502), uncertain, 0},
		{"redirect", func(w http.ResponseWriter, r *http.Request) {
			http.Redirect(w, r, "/again", http.StatusTemporaryRedirect)
		}, uncertain, 0},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			f := newFake(t, "")
			sent := 0
			f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
				if method != "tools/call" {
					next.ServeHTTP(w, r)
					return
				}
				f.mu.Lock()
				sent++
				f.mu.Unlock()
				tt.respond(w, r)
			}
			j := reached(t, f, tools.Options{})

			end := j.Call(context.Background(), call("echo"))

			assert.Equal(t, tt.outcome, end.GetOutcome(), end.GetMessage())
			if tt.outcome == failed {
				assert.Equal(t, tt.reason, failure(t, end).GetReason())
			}
			f.mu.Lock()
			defer f.mu.Unlock()
			assert.Equal(t, 1, sent)
		})
	}
}

func TestACallThatCannotBeSent(t *testing.T) {
	f := newFake(t, "")
	j := reached(t, f, tools.Options{})
	tests := []struct {
		name   string
		call   *toolsv1alpha1.Call
		reason toolsv1alpha1.CallFailureReason
	}{
		{"an unknown tool", call("nothing"), toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_NO_TOOL},
		{"arguments that are no object", &toolsv1alpha1.Call{Tool: "echo", Arguments: "[1]"}, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS},
		{"arguments that are no JSON", &toolsv1alpha1.Call{Tool: "echo", Arguments: "{"}, toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			assert.Equal(t, tt.reason, failure(t, j.Call(context.Background(), tt.call)).GetReason())
			assert.Zero(t, f.count())
		})
	}
	// The control: a call that nothing is wrong with reaches the tool.
	callEnd(t, j.Call(context.Background(), call("echo")))
	assert.Equal(t, 1, f.count())
}

// A model mends a call by what the server said of it. The log keeps none of that.
func TestTheMessageOfAServersErrorGoesToTheCallerAndNotToTheLog(t *testing.T) {
	const said = "the argument region is missing."
	tests := []struct {
		name    string
		status  int
		code    int
		message string
	}{
		{"invalid params", http.StatusOK, -32602, "the server refused the arguments"},
		{"method not found", http.StatusOK, -32601, "the server refused the request"},
		{"with a status that refuses", http.StatusBadRequest, -32602, "the server refused the arguments"},
		{"unauthorized", http.StatusUnauthorized, -32000, "the server refused the caller"},
		{"internal error", http.StatusOK, -32603, "the call was broken off"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			f := newFake(t, "")
			f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
				if method != "tools/call" {
					next.ServeHTTP(w, r)
					return
				}
				w.Header().Set("Content-Type", "application/json")
				w.WriteHeader(tt.status)
				answer(w, rawID(r), "error", object{"code": tt.code, "message": said + strings.Repeat("é", 1<<10), "data": "not this"})
			}
			log := &lockedLog{}
			j := join(t, mcp.Config{URL: f.url}, tools.Options{}, log)
			require.True(t, j.next(t).Reachable)

			end := j.Call(context.Background(), call("echo"))

			sent, found := strings.CutPrefix(end.GetMessage(), tt.message+": ")
			require.True(t, found, end.GetMessage())
			assert.True(t, strings.HasPrefix(sent, said), sent)
			// 1 KiB, less the half of a character.
			assert.Len(t, sent, 1<<10-1)
			assert.True(t, utf8.ValidString(sent))
			assert.NotContains(t, end.GetMessage(), "not this")
			log.mu.Lock()
			defer log.mu.Unlock()
			assert.NotContains(t, log.text.String(), "region")
		})
	}
}

func TestNothingOfTheAddressGoesIntoTheEndOfACall(t *testing.T) {
	f := newFake(t, "")
	j := join(t, mcp.Config{URL: f.url + "?key=secret-in-the-query"}, tools.Options{}, nil)
	require.True(t, j.next(t).Reachable)
	f.wrap = func(http.ResponseWriter, *http.Request, string, http.Handler) { panic(http.ErrAbortHandler) }

	end := j.Call(context.Background(), call("echo"))

	assert.Equal(t, "the call was broken off", end.GetMessage())
}
