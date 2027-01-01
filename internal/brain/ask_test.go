package brain_test

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/brain"
	"github.com/garamsh/adam/internal/brain/anthropic"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	textv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
)

// apiKey is not a key of anything.
const apiKey = "test-key-that-must-not-leak"

// api is a fake of the Messages API. It answers each request with the next of its responses, and
// the last one from then on.
type api struct {
	w         *world
	server    *httptest.Server
	mu        sync.Mutex
	responses []response
	// at are the times of the requests by the body's clock, and bodies what they held.
	at     []int64
	bodies []string
	counts int
	// counted is what the API counts for a request.
	counted int
}

type response func(a *api, w http.ResponseWriter, r *http.Request)

func newAPI(t *testing.T, w *world, responses ...response) *api {
	a := &api{w: w, responses: responses}
	a.server = httptest.NewServer(http.HandlerFunc(func(rw http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		if strings.HasSuffix(r.URL.Path, "/count_tokens") {
			a.mu.Lock()
			a.counts++
			a.mu.Unlock()
			rw.Header().Set("Content-Type", "application/json")
			fmt.Fprintf(rw, `{"input_tokens":%d}`, a.counted)
			return
		}
		now := w.NowNs()
		a.mu.Lock()
		next := a.responses[min(len(a.at), len(a.responses)-1)]
		a.at = append(a.at, now)
		a.bodies = append(a.bodies, string(body))
		a.mu.Unlock()
		next(a, rw, r)
	}))
	t.Cleanup(a.server.Close)
	return a
}

// provider is the adapter, with a mark for the world while a call is under way.
func (a *api) provider() brain.Provider {
	return counting{a.w, anthropic.NewProvider(apiKey, a.server.Client(), a.server.URL)}
}

type counting struct {
	w        *world
	provider brain.Provider
}

func (c counting) Answer(ctx context.Context, request brain.Request, alive func()) (brain.Answer, error) {
	c.w.do(func() { c.w.busy++ })
	defer c.w.do(func() { c.w.busy-- })
	return c.provider.Answer(ctx, request, alive)
}

// waits are the times between one request and the next.
func (a *api) waits() []time.Duration {
	a.mu.Lock()
	defer a.mu.Unlock()
	var waits []time.Duration
	for i := 1; i < len(a.at); i++ {
		waits = append(waits, time.Duration(a.at[i]-a.at[i-1]))
	}
	return waits
}

type event struct {
	name string
	data string
}

func events(stop string, blocks ...event) []event {
	all := []event{{"message_start", `{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"fake-model","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":1}}}`}}
	all = append(all, blocks...)
	return append(all,
		event{"message_delta", fmt.Sprintf(`{"type":"message_delta","delta":{"stop_reason":%q,"stop_sequence":null},"usage":{"output_tokens":5}}`, stop)},
		event{"message_stop", `{"type":"message_stop"}`})
}

func textBlock(words string) []event {
	encoded, _ := json.Marshal(words)
	return []event{
		{"content_block_start", `{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}`},
		{"content_block_delta", fmt.Sprintf(`{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":%s}}`, encoded)},
		{"content_block_stop", `{"type":"content_block_stop","index":0}`},
	}
}

func toolBlock(id, name, input string) []event {
	encoded, _ := json.Marshal(input)
	return []event{
		{"content_block_start", fmt.Sprintf(`{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":%q,"name":%q,"input":{}}}`, id, name)},
		{"content_block_delta", fmt.Sprintf(`{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":%s}}`, encoded)},
		{"content_block_stop", `{"type":"content_block_stop","index":0}`},
	}
}

func stream(all []event) response {
	return func(_ *api, w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		for _, e := range all {
			fmt.Fprintf(w, "event: %s\ndata: %s\n\n", e.name, e.data)
		}
	}
}

func says(words string) response { return stream(events("end_turn", textBlock(words)...)) }

func asks(stop, name, input string) response {
	return func(a *api, w http.ResponseWriter, r *http.Request) {
		a.mu.Lock()
		id := fmt.Sprintf("toolu_%d", len(a.at))
		a.mu.Unlock()
		stream(events(stop, toolBlock(id, name, input)...))(a, w, r)
	}
}

// status answers with an error. Its message holds the key, as an API's message may.
func status(code int, errorType string, headers ...string) response {
	return func(_ *api, w http.ResponseWriter, _ *http.Request) {
		for i := 0; i+1 < len(headers); i += 2 {
			w.Header().Set(headers[i], headers[i+1])
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(code)
		detail := ""
		if errorType == "spend" {
			errorType, detail = "rate_limit_error", `,"details":{"error_code":"enforced_spend_limit_reached"}`
		}
		fmt.Fprintf(w, `{"type":"error","error":{"type":%q,"message":"bad key %s"%s}}`, errorType, apiKey, detail)
	}
}

// brokenStream ends without its last events.
func brokenStream() response {
	return stream(events("tool_use", toolBlock("toolu_b", "run", `{"command":"echo cut"}`)...)[:3])
}

// unendedStream holds a whole tool call and its stop reason, but not the event that ends it.
func unendedStream() response {
	all := events("tool_use", toolBlock("toolu_u", "run", `{"command":"echo cut"}`)...)
	return stream(all[:len(all)-1])
}

func silentStream() response {
	return func(a *api, w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		a.w.do(func() { a.w.silent++ })
		defer a.w.do(func() { a.w.silent-- })
		<-r.Context().Done()
	}
}

func repeat(r response, n int) []response {
	all := make([]response, n)
	for i := range all {
		all[i] = r
	}
	return all
}

const ms = time.Millisecond

func TestServiceRunAsksTheModelAgain(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		responses []response
		waits     []time.Duration
	}{
		"408":                              {[]response{status(408, "timeout_error"), says("ok")}, []time.Duration{500 * ms}},
		"409":                              {[]response{status(409, "conflict_error"), says("ok")}, []time.Duration{500 * ms}},
		"429 with the time of the API":     {[]response{status(429, "rate_limit_error", "retry-after", "7"), says("ok")}, []time.Duration{7 * time.Second}},
		"529, doubled each time":           {[]response{status(529, "overloaded_error"), status(500, "api_error"), status(503, "api_error"), says("ok")}, []time.Duration{500 * ms, time.Second, 2 * time.Second}},
		"a 400 that the API wants again":   {[]response{status(400, "invalid_request_error", "x-should-retry", "true"), says("ok")}, []time.Duration{500 * ms}},
		"a stream that breaks off":         {[]response{brokenStream(), says("ok")}, []time.Duration{500 * ms}},
		"a stream without its last event":  {[]response{unendedStream(), says("ok")}, []time.Duration{500 * ms}},
		"a stream that is silent":          {[]response{silentStream(), says("ok")}, []time.Duration{5*time.Minute + 500*ms}},
		"an error inside a stream":         {[]response{stream([]event{{"error", `{"type":"error","error":{"type":"overloaded_error","message":"busy"}}`}}), says("ok")}, []time.Duration{500 * ms}},
		"the delay grows to a minute only": {append(repeat(status(500, "api_error"), 9), says("ok")), []time.Duration{500 * ms, time.Second, 2 * time.Second, 4 * time.Second, 8 * time.Second, 16 * time.Second, 32 * time.Second, time.Minute, time.Minute}},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			a := newAPI(t, w, test.responses...)
			w.say("hello")
			w.run(a.provider(), settings(), w.saidTimes(1))

			assert.Equal(t, []string{"ok"}, w.texts())
			assert.Equal(t, test.waits, a.waits())
			assert.Empty(t, w.ran, "a part of an answer caused an action")
		})
	}
}

// late is a provider whose calls begin only after the world has seen nothing happen for a while, as
// on a busy machine.
type late struct{ provider brain.Provider }

func (l late) Answer(ctx context.Context, request brain.Request, alive func()) (brain.Answer, error) {
	time.Sleep(4 * settle)
	return l.provider.Answer(ctx, request, alive)
}

func TestServiceRunWaitsForACallThatIsSlowToBegin(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	a := newAPI(t, w, brokenStream(), says("ok"))
	w.say("hello")
	w.run(late{a.provider()}, settings(), w.saidTimes(1))

	assert.Equal(t, []string{"ok"}, w.texts())
	assert.Equal(t, []time.Duration{500 * ms}, a.waits())
}

func TestServiceRunWaitsForTheModelAfterTenTries(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	a := newAPI(t, w, append(repeat(status(500, "api_error"), 12), says("ok"))...)
	w.say("hello")
	w.run(a.provider(), settings(), w.saidTimes(1))

	waits := a.waits()
	require.Len(t, waits, 12)
	assert.Equal(t, []time.Duration{5 * time.Minute, 5 * time.Minute, 5 * time.Minute}, waits[9:])
	assert.Contains(t, activities(w), corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_MODEL)
	assert.Equal(t, []string{"ok"}, w.texts())
}

// waiting are the reports that the model's API takes no requests, and the activities after the first.
func waiting(w *world) (said []*pluginv1.BrainReport, after []corev1.BrainActivity) {
	for _, report := range w.reports {
		if report.GetActivity() == corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_MODEL {
			said = append(said, report)
		} else if len(said) > 0 {
			after = append(after, report.GetActivity())
		}
	}
	return said, after
}

func TestServiceRunSaysOnceThatTheModelTakesNoRequests(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		responses []response
		cause     textv1.Cause
	}{
		"429 for eight tries":            {repeat(status(429, "rate_limit_error"), 8), textv1.Cause_CAUSE_USAGE_LIMIT},
		"429 for twelve tries":           {repeat(status(429, "rate_limit_error"), 12), textv1.Cause_CAUSE_USAGE_LIMIT},
		"529 for twelve tries":           {repeat(status(529, "overloaded_error"), 12), textv1.Cause_CAUSE_OTHER},
		"one 429 that names a long time": {repeat(status(429, "rate_limit_error", "retry-after", "3600"), 1), textv1.Cause_CAUSE_USAGE_LIMIT},
		"529, and 429 in the same wait":  {append(repeat(status(529, "overloaded_error"), 10), repeat(status(429, "rate_limit_error"), 2)...), textv1.Cause_CAUSE_OTHER},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			a := newAPI(t, w, append(test.responses, says("ok"))...)
			w.say("hello")
			w.run(a.provider(), settings(), w.saidTimes(1))

			said, after := waiting(w)
			require.Len(t, said, 1)
			assert.Equal(t, test.cause, said[0].GetCause())
			assert.NotContains(t, said[0].GetMessage(), apiKey)
			assert.Equal(t, []corev1.BrainActivity{corev1.BrainActivity_BRAIN_ACTIVITY_WORKING, corev1.BrainActivity_BRAIN_ACTIVITY_IDLE}, after)
			assert.Equal(t, []string{"ok"}, w.texts())
		})
	}
}

func TestServiceRunSaysAMinuteAfterTheFirstFailureThatTheModelTakesNoRequests(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	a := newAPI(t, w, status(429, "rate_limit_error", "retry-after", "3600"), says("ok"))
	w.say("hello")
	told := func() bool { said, _ := waiting(w); return len(said) == 1 }
	w.run(a.provider(), settings(), told)

	assert.Equal(t, time.Minute, time.Duration(w.now-a.at[0]))
}

func TestServiceRunSaysNothingOfAShortWait(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	a := newAPI(t, w, append(repeat(status(429, "rate_limit_error"), 6), says("ok"))...)
	w.say("hello")
	w.run(a.provider(), settings(), w.saidTimes(1))

	said, _ := waiting(w)
	assert.Empty(t, said)
}

// An older device refuses an action with a field that it does not know.
func TestServiceRunKeepsTheCauseFromADeviceThatDoesNotKnowIt(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.devices[2].Kind.Minor = 0
	a := newAPI(t, w, status(401, "authentication_error"))
	w.say("hello")
	w.run(a.provider(), settings(), w.saidTimes(1))

	assert.Equal(t, textv1.Purpose_PURPOSE_REPORT, w.said[0].purpose)
	assert.Equal(t, textv1.Cause_CAUSE_UNSPECIFIED, w.said[0].cause)
}

func TestServiceRunKeepsTheCauseOverARestart(t *testing.T) {
	t.Parallel()
	for killAt := 1; killAt <= 5; killAt++ {
		for _, after := range []bool{false, true} {
			w := newWorld(t)
			w.killAt, w.killAfter = killAt, after
			a := newAPI(t, w, status(402, "billing_error"))
			w.say("hello")
			w.run(a.provider(), settings(), w.saidTimes(1))

			require.GreaterOrEqual(t, w.writes, killAt, "the brain was not killed")
			assert.Equal(t, textv1.Cause_CAUSE_BALANCE_EMPTY, w.said[0].cause)
		}
	}
}

func lastReport(w *world) *pluginv1.BrainReport { return w.reports[len(w.reports)-1] }

func activities(w *world) []corev1.BrainActivity {
	var all []corev1.BrainActivity
	for _, report := range w.reports {
		all = append(all, report.GetActivity())
	}
	return all
}

func TestServiceRunStopsTheTaskWithoutAskingAgain(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		response response
		told     string
		stuck    bool
		cause    textv1.Cause
	}{
		"401":                        {status(401, "authentication_error"), "the key was refused (status 401)", true, textv1.Cause_CAUSE_KEY_REFUSED},
		"403":                        {status(403, "permission_error"), "the key was refused (status 403)", true, textv1.Cause_CAUSE_KEY_REFUSED},
		"403 without a type":         {status(403, ""), "the key was refused (status 403)", true, textv1.Cause_CAUSE_KEY_REFUSED},
		"403 for what was asked":     {status(403, "invalid_request_error"), "status 403 invalid_request_error", false, textv1.Cause_CAUSE_OTHER},
		"403 for a limit":            {status(403, "rate_limit_error"), "status 403 rate_limit_error", false, textv1.Cause_CAUSE_USAGE_LIMIT},
		"402":                        {status(402, "billing_error"), "status 402 billing_error", false, textv1.Cause_CAUSE_BALANCE_EMPTY},
		"a spending limit":           {status(429, "spend"), "status 429 rate_limit_error", false, textv1.Cause_CAUSE_USAGE_LIMIT},
		"another 4xx":                {status(404, "not_found_error"), "status 404 not_found_error", false, textv1.Cause_CAUSE_OTHER},
		"a 500 not to be repeated":   {status(500, "api_error", "x-should-retry", "false"), "status 500 api_error", false, textv1.Cause_CAUSE_OTHER},
		"a 400 that is not too long": {status(400, "invalid_request_error"), "status 400 invalid_request_error", false, textv1.Cause_CAUSE_OTHER},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			a := newAPI(t, w, test.response)
			w.say("hello")
			w.run(a.provider(), settings(), w.saidTimes(1))

			assert.Len(t, a.at, 1)
			assert.Contains(t, w.said[0].text, test.told)
			assert.Equal(t, test.cause, w.said[0].cause)
			assert.Equal(t, []uint64{1}, w.said[0].answers)
			assert.Equal(t, test.stuck, slices.Contains(activities(w), corev1.BrainActivity_BRAIN_ACTIVITY_STUCK))
		})
	}
}

func TestServiceRunStaysStuckWithoutWorkAfterARefusedKey(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	a := newAPI(t, w, status(401, "authentication_error"), says("ok"))
	w.say("hello")
	w.run(a.provider(), settings(), w.saidTimes(1))

	// Stuck with work while the report of the stop is due, and without once it is said.
	assert.Equal(t, "BRAIN_ACTIVITY_STUCK", lastReport(w).GetActivity().String())
	assert.True(t, lastReport(w).GetNoWork())

	// A brain that is started again still says so.
	before := len(w.reports)
	w.run(a.provider(), settings(), func() bool { return len(w.reports) > before })
	assert.Equal(t, "BRAIN_ACTIVITY_STUCK", lastReport(w).GetActivity().String())
	assert.True(t, lastReport(w).GetNoWork())

	// The next task ends it.
	w.say("again")
	w.run(a.provider(), settings(), w.saidTimes(2))
	assert.Equal(t, "BRAIN_ACTIVITY_IDLE", lastReport(w).GetActivity().String())
}

func TestServiceRunSummarizesOnceForARequestThatIsTooLong(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		tooLong response
		counted int
	}{
		"413":                                  {status(413, "request_too_large"), 0},
		"400 and the count is over the window": {status(400, "invalid_request_error"), 199_000},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			a := newAPI(t, w, test.tooLong, says("the summary"), says("ok"))
			a.counted = test.counted
			w.say("hello")
			w.run(a.provider(), settings(), w.saidTimes(1))

			assert.Equal(t, []string{"ok"}, w.texts())
			require.Len(t, a.bodies, 3)
			assert.Contains(t, a.bodies[2], "the summary")
		})
	}
	t.Run("also after the summary", func(t *testing.T) {
		t.Parallel()
		w := newWorld(t)
		a := newAPI(t, w, status(413, "request_too_large"), says("the summary"), status(413, "request_too_large"))
		w.say("hello")
		w.run(a.provider(), settings(), w.saidTimes(1))

		assert.Len(t, a.at, 3)
		assert.Contains(t, w.said[0].text, "too long, also after a summary")
	})
}

// blockedLater is a provider whose gateway refuses every call after the first.
type blockedLater struct {
	provider brain.Provider
	calls    atomic.Int32
}

func (b *blockedLater) Answer(ctx context.Context, request brain.Request, alive func()) (brain.Answer, error) {
	if b.calls.Add(1) > 1 {
		return brain.Answer{}, &brain.Failure{Kind: brain.FailureBlocked, Reason: "the gateway said no"}
	}
	return b.provider.Answer(ctx, request, alive)
}

func TestServiceRunStopsWhenTheGatewayBlocksTheCallForASummary(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	a := newAPI(t, w, status(413, "request_too_large"), says("ok"))
	w.say("hello")
	w.run(&blockedLater{provider: a.provider()}, settings(), w.saidTimes(1))

	assert.Len(t, a.at, 1)
	assert.Contains(t, w.said[0].text, "the gateway said no")
	assert.Contains(t, activities(w), corev1.BrainActivity_BRAIN_ACTIVITY_STUCK)
}

func TestServiceRunActsOnNothingOfAnAnswerThatDidNotEnd(t *testing.T) {
	t.Parallel()
	cut := asks("max_tokens", "run", `{"command":"echo never"}`)
	for name, test := range map[string]struct {
		responses []response
		requests  int
		told      string
	}{
		"cut off":             {[]response{cut, says("smaller")}, 2, "smaller"},
		"cut off three times": {repeat(cut, 3), 3, "cut off at its length limit three times"},
		"refused":             {[]response{asks("refusal", "run", `{"command":"echo never"}`)}, 1, "the model refused to answer"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			a := newAPI(t, w, test.responses...)
			w.say("hello")
			w.run(a.provider(), settings(), w.saidTimes(1))

			assert.Empty(t, w.ran)
			assert.Len(t, a.at, test.requests)
			assert.Contains(t, w.said[0].text, test.told)
		})
	}
}

func TestServiceRunGivesTheModelWhatCameOfItsCalls(t *testing.T) {
	t.Parallel()
	nothing := asks("tool_use", "nothing", `{}`)
	same := asks("tool_use", "run", `{"command":"echo same"}`)
	for name, test := range map[string]struct {
		responses []response
		requests  int
		ran       int
		// sent is in some request, and told in the text at the end.
		sent string
		told string
	}{
		"a call that names no tool":     {[]response{nothing, says("ok")}, 2, 0, "there is no tool nothing", "ok"},
		"three such calls in a row":     {repeat(nothing, 3), 3, 0, "there is no tool nothing", "three tool calls in a row"},
		"a call that cannot be read":    {[]response{asks("tool_use", "run", `{"cmd":1}`), says("ok")}, 2, 0, "the arguments cannot be read", "ok"},
		"a command with an error":       {[]response{asks("tool_use", "run", `{"command":"fail"}`), says("ok")}, 2, 1, "exit status 1", "ok"},
		"an action that failed":         {[]response{asks("tool_use", "read", `{"path":"/none"}`), says("ok")}, 2, 0, "there is no such file", "ok"},
		"an action that is uncertain":   {[]response{asks("tool_use", "run", `{"command":"uncertain"}`), says("ok")}, 2, 1, "this may have run", "ok"},
		"the same call again and again": {repeat(same, 8), 8, 8, "several times in a row", "eight times in a row"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			a := newAPI(t, w, test.responses...)
			w.say("hello")
			w.run(a.provider(), settings(), w.saidTimes(1))

			assert.Len(t, a.at, test.requests)
			assert.Len(t, w.ran, test.ran)
			assert.True(t, slices.ContainsFunc(a.bodies, func(body string) bool { return strings.Contains(body, test.sent) }) || len(a.bodies) == 1, "not sent to the model: %s", test.sent)
			assert.Contains(t, w.said[0].text, test.told)
		})
	}
}

func TestServiceRunEndsACallOfTheModelAtACancel(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	cancelled := func(a *api, rw http.ResponseWriter, r *http.Request) {
		a.w.do(func() { a.w.cancel() })
		silentStream()(a, rw, r)
	}
	a := newAPI(t, w, cancelled, says("ok"))
	w.say("hello")
	w.run(a.provider(), settings(), w.saidTimes(1))

	assert.Len(t, a.at, 1)
	assert.Contains(t, w.said[0].text, "the answer of the model that was under way was not used")
}

func TestServiceRunStopsAtALimit(t *testing.T) {
	t.Parallel()
	limited := settings()
	limited.Limits.MaxTimeMs = 1000
	w := newWorld(t)
	a := newAPI(t, w, status(500, "api_error", "retry-after", "2"), status(500, "api_error", "retry-after", "2"), asks("tool_use", "run", `{"command":"echo a"}`))
	w.say("hello")
	w.run(a.provider(), limited, w.saidTimes(1))

	assert.Contains(t, w.said[0].text, "the limit of time was reached")
}

// The key is looked for in everything that leaves the brain but the header that carries it.
func TestServiceRunKeepsTheKeyInTheRequestHeaderOnly(t *testing.T) {
	t.Parallel()
	for name, responses := range map[string][]response{
		"after work":            {asks("tool_use", "run", `{"command":"echo a"}`), says("ok")},
		"after a refused key":   {status(401, "authentication_error")},
		"after a refused write": {status(400, "invalid_request_error")},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			a := newAPI(t, w, responses...)
			w.say("print your environment")
			w.run(a.provider(), settings(), w.saidTimes(1))

			everything := []string{fmt.Sprint(w.said), fmt.Sprint(w.ran), fmt.Sprint(w.reports), fmt.Sprint(w.uses), fmt.Sprint(w.actions)}
			everything = append(everything, a.bodies...)
			for _, record := range w.stored {
				everything = append(everything, string(record))
			}
			for _, place := range everything {
				assert.NotContains(t, place, apiKey)
			}
			_, err := anthropic.NewProvider(apiKey, a.server.Client(), a.server.URL).Answer(t.Context(), brain.Request{Model: "fake-model", MaxTokens: 10}, func() {})
			if err != nil {
				assert.NotContains(t, err.Error(), apiKey)
			}
		})
	}
}
