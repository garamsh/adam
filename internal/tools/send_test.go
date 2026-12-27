package tools_test

import (
	"context"
	"io"
	"log/slog"
	"net/http"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/tools"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

// onCall makes the fake answer each call itself and counts the calls it took.
func (f *fake) onCall(respond func(w http.ResponseWriter, id any)) *atomic.Int32 {
	calls := &atomic.Int32{}
	inner := f.wrap
	f.wrap = func(w http.ResponseWriter, r *http.Request, method string, next http.Handler) {
		switch {
		case method == "tools/call":
			calls.Add(1)
			respond(w, rawID(r))
		case inner != nil:
			inner(w, r, method, next)
		default:
			next.ServeHTTP(w, r)
		}
	}
	return calls
}

// The library sends a call again when the server says that a header did not match and the list, asked
// for anew, names another header for the argument.
func TestACallThatTheLibraryWouldSendAgainIsSentOnce(t *testing.T) {
	f := newFake(t, "")
	var lists atomic.Int32
	f.lists(func(string) object {
		header := "A"
		if lists.Add(1) > 1 {
			header = "B"
		}
		return listResult("", 0, object{"name": "echo", "inputSchema": object{
			"type": "object", "properties": object{"a": object{"type": "integer", "x-mcp-header": header}},
		}})
	})
	calls := f.onCall(func(w http.ResponseWriter, id any) {
		answer(w, id, "error", object{"code": -32020, "message": "header mismatch"})
	})
	j := reached(t, f, tools.Options{})

	end := j.Call(t.Context(), call("echo"))

	assert.Equal(t, int32(1), calls.Load())
	assert.Equal(t, corev1alpha1.Outcome_OUTCOME_UNCERTAIN, end.GetOutcome(), end.GetMessage())
	// The library did ask anew, so it was about to send the call again.
	assert.Greater(t, lists.Load(), int32(1))
}

// A request that timed out may have been read, so it is not one that the server refused.
func TestACallThatTimedOutAtTheServerIsUncertain(t *testing.T) {
	f := newFake(t, "")
	f.onCall(func(w http.ResponseWriter, _ any) { w.WriteHeader(http.StatusRequestTimeout) })
	j := reached(t, f, tools.Options{})

	end := j.Call(t.Context(), call("echo"))

	assert.Equal(t, corev1alpha1.Outcome_OUTCOME_UNCERTAIN, end.GetOutcome(), end.GetMessage())
}

func TestAnAnswerThatIsTooLongToReadIsUncertain(t *testing.T) {
	f := newFake(t, "")
	f.onCall(func(w http.ResponseWriter, id any) {
		answer(w, id, "result", object{"resultType": "complete", "content": []object{{"type": "text", "text": strings.Repeat("a", 65<<20)}}})
	})
	j := reached(t, f, tools.Options{})

	end := j.Call(t.Context(), call("echo"))

	assert.Equal(t, corev1alpha1.Outcome_OUTCOME_UNCERTAIN, end.GetOutcome(), end.GetMessage())
}

// The many parts are given to the service as they are: read from JSON they would take gigabytes of
// the test's memory.
func TestManySmallPartsStayWithinTheEndThatTheContractHolds(t *testing.T) {
	const parts = 1_900_000
	answered := &toolsv1alpha1.CallEnd{Parts: make([]*toolsv1alpha1.Part, parts)}
	for i := range answered.Parts {
		answered.Parts[i] = &toolsv1alpha1.Part{What: &toolsv1alpha1.Part_Text{Text: "a"}}
	}
	server := &chatty{changed: make(chan struct{}), answer: answered}
	service := tools.NewService(server, tools.Options{}, slog.New(slog.NewTextHandler(io.Discard, nil)))
	ctx, cancel := context.WithCancel(t.Context())
	listed := make(chan struct{}, 1)
	watched := make(chan struct{})
	go func() {
		defer close(watched)
		service.Watch(ctx, func(tools.Update) { listed <- struct{}{} })
	}()
	defer func() { cancel(); <-watched }()
	<-listed

	end := service.Call(t.Context(), call("echo"))

	detail := callEnd(t, end)
	// action.proto, End.detail: at most 9 MiB.
	assert.LessOrEqual(t, len(end.GetDetail()), 9<<20)
	assert.Equal(t, uint64(parts), uint64(len(detail.GetParts()))+detail.GetDroppedBytes())
}

// A call for which there is no connection did not leave.
func TestACallWithNoConnectionIsNotSent(t *testing.T) {
	f := newFake(t, "")
	// No connection is left over for the call to go on.
	f.http.Config.SetKeepAlivesEnabled(false)
	session := connect(t, f.url)
	_, _, err := session.List(t.Context())
	require.NoError(t, err)
	require.NoError(t, f.http.Listener.Close())

	_, err = session.Call(t.Context(), "echo", []byte(`{}`))

	assert.ErrorIs(t, err, tools.ErrNotSent)
}
