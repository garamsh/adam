//go:build linux

package voice_test

import (
	"context"
	"crypto/tls"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/voice/openai/openaitest"
)

const (
	// loud is above what counts as silence of a sample.
	loud = 500
	// expectedAnswers is how many answers a run may begin: the answer that is cut off and the one after
	// it. The relay ends the run when another begins.
	expectedAnswers = 2
	// longestMessage is above any that either side sends.
	longestMessage = 32 << 20
)

// answered is what the API gave of one answer.
type answered struct {
	ID    string
	Items []string
	Sound []byte
	// Status is that of `response.done`, and Usage its use, when it came.
	Status string
	Usage  *usage
}

// sent is one message, without its sound.
type sent struct {
	At      time.Time       `json:"at"`
	FromAPI bool            `json:"from_api"`
	Type    string          `json:"type"`
	Message json.RawMessage `json:"message,omitempty"`
}

// span is a run of sound that is not silence, by when it passed the relay.
type span struct{ From, To time.Time }

// relay stands between the brain and an API, and takes down what goes each way. It ends the
// conversation at the limits of a run, whatever the brain or the API do.
type relay struct {
	// url is the API's, `ws` or `wss`, to the path before `/realtime`.
	url    string
	client *http.Client
	// most bounds the conversation in time, and mostTokens the max_output_tokens of its setup.
	most       time.Duration
	mostTokens float64

	mu       sync.Mutex
	opened   bool
	answers  []*answered
	messages []sent
	spoken   []span
	cuts     []uint64
	// stopped says why the relay ended the conversation itself.
	stopped string
}

func newRelay(url string, tlsConfig *tls.Config, most time.Duration, mostTokens int) *relay {
	return &relay{url: url, client: &http.Client{Transport: &http.Transport{TLSClientConfig: tlsConfig, Proxy: http.ProxyFromEnvironment}}, most: most, mostTokens: float64(mostTokens)}
}

// ServeHTTP takes one conversation: a second one could cost what no run has counted on.
func (r *relay) ServeHTTP(w http.ResponseWriter, request *http.Request) {
	r.mu.Lock()
	again := r.opened
	r.opened = true
	r.mu.Unlock()
	if again {
		http.Error(w, "one conversation a run", http.StatusForbidden)
		return
	}
	ctx, cancel := context.WithTimeout(request.Context(), r.most)
	defer cancel()
	up, response, err := websocket.Dial(ctx, r.url+"/realtime?"+request.URL.RawQuery, &websocket.DialOptions{
		HTTPClient: r.client,
		HTTPHeader: http.Header{"Authorization": {request.Header.Get("Authorization")}},
	})
	if err != nil {
		status := http.StatusBadGateway
		if response != nil {
			status = response.StatusCode
		}
		r.stop("the API gave no conversation: " + http.StatusText(status))
		http.Error(w, "no conversation", status)
		return
	}
	defer func() { _ = up.CloseNow() }()
	down, err := websocket.Accept(w, request, nil)
	if err != nil {
		return
	}
	defer func() { _ = down.CloseNow() }()
	up.SetReadLimit(longestMessage)
	down.SetReadLimit(longestMessage)
	var both sync.WaitGroup
	pass := func(from, to *websocket.Conn, fromAPI bool) {
		defer cancel()
		for {
			kind, data, err := from.Read(ctx)
			if err != nil || !r.take(data, fromAPI) || to.Write(ctx, kind, data) != nil {
				return
			}
		}
	}
	both.Go(func() { pass(up, down, true) })
	both.Go(func() { pass(down, up, false) })
	both.Wait()
}

func (r *relay) stop(why string) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.stopped == "" {
		r.stopped = why
	}
}

// take notes one message, and says whether it may go on.
func (r *relay) take(data []byte, fromAPI bool) bool {
	now := time.Now()
	var message struct {
		Type       string `json:"type"`
		Delta      string `json:"delta"`
		Audio      []byte `json:"audio"`
		ResponseID string `json:"response_id"`
		ItemID     string `json:"item_id"`
		AudioEndMs uint64 `json:"audio_end_ms"`
		Session    struct {
			MaxOutputTokens any `json:"max_output_tokens"`
		} `json:"session"`
		Response struct {
			ID     string `json:"id"`
			Status string `json:"status"`
			Usage  *usage `json:"usage"`
		} `json:"response"`
	}
	_ = json.Unmarshal(data, &message)
	r.mu.Lock()
	defer r.mu.Unlock()
	noted := sent{At: now, FromAPI: fromAPI, Type: message.Type}
	switch message.Type {
	case "input_audio_buffer.append":
		r.hear(now, message.Audio)
		return true
	case "response.output_audio.delta":
		if a := r.answer(message.ResponseID); a != nil {
			sound, _ := base64.StdEncoding.DecodeString(message.Delta)
			a.Sound = append(a.Sound, sound...)
			if len(a.Items) == 0 || a.Items[len(a.Items)-1] != message.ItemID {
				a.Items = append(a.Items, message.ItemID)
			}
		}
		// The sound stays in memory and is in no record.
		r.messages = append(r.messages, noted)
		return true
	}
	noted.Message = json.RawMessage(data)
	r.messages = append(r.messages, noted)
	switch {
	case message.Type == "session.update" && !fromAPI:
		if most, ok := message.Session.MaxOutputTokens.(float64); !ok || most > r.mostTokens {
			r.stopped = "the setup allows longer answers than the run has counted on"
			return false
		}
	case message.Type == "conversation.item.truncate" && !fromAPI:
		r.cuts = append(r.cuts, message.AudioEndMs)
	case message.Type == "response.created":
		r.answers = append(r.answers, &answered{ID: message.Response.ID})
		if len(r.answers) > expectedAnswers {
			r.stopped = "more answers began than the run has counted on"
			return false
		}
	case message.Type == "response.done":
		if a := r.answer(message.Response.ID); a != nil {
			a.Status, a.Usage = message.Response.Status, message.Response.Usage
		}
	}
	return true
}

func (r *relay) answer(id string) *answered {
	for _, a := range r.answers {
		if a.ID == id {
			return a
		}
	}
	return nil
}

// hear notes where the sound that passes is not silence. A pause of 300 ms ends a span.
func (r *relay) hear(now time.Time, sound []byte) {
	count := len(sound) / 2
	for i := range count {
		sample := int(int16(binary.LittleEndian.Uint16(sound[2*i:])))
		if sample > -loud && sample < loud {
			continue
		}
		// The last sample of a message was heard when it came.
		at := now.Add(-time.Duration(count-1-i) * time.Second / 24_000)
		if last := len(r.spoken) - 1; last >= 0 && at.Sub(r.spoken[last].To) < 300*time.Millisecond {
			r.spoken[last].To = at
			continue
		}
		r.spoken = append(r.spoken, span{From: at, To: at})
	}
}

// record is what a run brought so far.
type record struct {
	Answers  []answered
	Messages []sent
	Spoken   []span
	Cuts     []uint64
	Stopped  string
	Opened   bool
}

func (r *relay) record() record {
	r.mu.Lock()
	defer r.mu.Unlock()
	all := record{Stopped: r.stopped, Opened: r.opened}
	for _, a := range r.answers {
		all.Answers = append(all.Answers, *a)
	}
	all.Messages = append(all.Messages, r.messages...)
	all.Spoken = append(all.Spoken, r.spoken...)
	all.Cuts = append(all.Cuts, r.cuts...)
	return all
}

func TestRelay_EndsARunThatCouldCostMoreThanCounted(t *testing.T) {
	t.Parallel()
	update := func(most string) []byte {
		return []byte(`{"type": "session.update", "session": {"max_output_tokens": ` + most + `}}`)
	}
	began := []byte(`{"type": "response.created", "response": {"id": "r"}}`)
	for name, run := range map[string]struct {
		messages [][]byte
		fromAPI  bool
		passes   []bool
	}{
		"an answer of any length":   {messages: [][]byte{update(`"inf"`)}, passes: []bool{false}},
		"a longer answer":           {messages: [][]byte{update("1001"), update("1000")}, passes: []bool{false, true}},
		"a third answer":            {messages: [][]byte{began, began, began}, fromAPI: true, passes: []bool{true, true, false}},
		"two answers and their end": {messages: [][]byte{began, began}, fromAPI: true, passes: []bool{true, true}},
	} {
		r := newRelay("", nil, time.Second, 1000)
		var passes []bool
		for _, message := range run.messages {
			passes = append(passes, r.take(message, run.fromAPI))
		}

		assert.Equal(t, run.passes, passes, name)
	}
}

func TestRelay_TakesOneConversationThatEndsInTime(t *testing.T) {
	t.Parallel()
	fake := openaitest.New("key")
	upstream := httptest.NewServer(fake)
	t.Cleanup(upstream.Close)
	relay := newRelay("ws"+strings.TrimPrefix(upstream.URL, "http")+"/v1", nil, 200*time.Millisecond, 1000)
	server := httptest.NewServer(relay)
	t.Cleanup(server.Close)
	ctx, cancel := context.WithTimeout(t.Context(), within)
	defer cancel()
	dial := func() (*websocket.Conn, *http.Response, error) {
		return websocket.Dial(ctx, "ws"+strings.TrimPrefix(server.URL, "http")+"?model=m", &websocket.DialOptions{HTTPHeader: http.Header{"Authorization": {"Bearer key"}}})
	}

	first, _, err := dial()
	require.NoError(t, err)
	_, response, err := dial()
	require.Error(t, err)
	assert.Equal(t, http.StatusForbidden, response.StatusCode)
	for err = nil; err == nil; {
		_, _, err = first.Read(ctx)
	}
	assert.NoError(t, ctx.Err(), "the relay ended the conversation")
}
