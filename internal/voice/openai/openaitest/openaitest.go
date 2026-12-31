// Package openaitest has a fake of OpenAI's Realtime API over a WebSocket, for tests: it needs no key
// of anyone and no network. Its messages are those of the recorded session in session.json, which was
// written from the API's public documents. The page of each message stands beside it there. The
// answers of the model also hold the fields that the API sent beyond its documents in a run on
// 2027-01-01.
package openaitest

import (
	"context"
	_ "embed"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"maps"
	"net/http"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket"
)

// Rate is the samples of one second, of what it hears and of what it says: signed 16 bits,
// little-endian, one channel.
const Rate = 24_000

const (
	samplesPerMs   = Rate / 1000
	bytesPerSample = 2
	// quiet is how much silence ends what a person says, the API's own default.
	quiet = Rate / 2
	// deltaSamples is the sound of one message.
	deltaSamples = Rate / 10
	// longestMessage is above any that a brain sends.
	longestMessage = 1 << 20
	// wave is after how many samples the sound of an answer begins again.
	wave = 4096
	// mostAnswers is how many answers have a sound of their own.
	mostAnswers = 7
)

//go:embed session.json
var recorded []byte

// Answer is one answer that the model gives.
type Answer struct {
	// Sound is how long it is.
	Sound time.Duration
	// Unfinished says that the model goes on with it until it is stopped: its last message does not
	// come before.
	Unfinished bool
}

// Cut is what the API was told of an answer that was cut off.
type Cut struct {
	Item    string
	HeardMs uint64
}

// Conversation is what one connection brought.
type Conversation struct {
	// Setup is the session of the last session.update.
	Setup map[string]any
	// Heard is how many samples came that are no silence.
	Heard int
	// Said are the texts.
	Said []string
	// Answers are the items of the answers that began, in order.
	Answers []string
	Cuts    []Cut
	// Errors are the codes of the errors that it was answered.
	Errors []string
}

// API is the fake. It is an http.Handler.
type API struct {
	key     string
	answers []Answer
	events  map[string]json.RawMessage

	mu            sync.Mutex
	given         int
	refused       int
	conversations []*Conversation
}

// New returns a fake that takes this key only and gives these answers one after another, the last one
// again and again. After speech it answers by itself, and to a text when it is asked to.
func New(key string, answers ...Answer) *API {
	var messages []struct {
		Event json.RawMessage `json:"event"`
	}
	if err := json.Unmarshal(recorded, &messages); err != nil {
		panic(err)
	}
	events := map[string]json.RawMessage{}
	for _, message := range messages {
		var named struct {
			Type string `json:"type"`
		}
		if err := json.Unmarshal(message.Event, &named); err != nil {
			panic(err)
		}
		events[named.Type] = message.Event
	}
	return &API{key: key, answers: answers, events: events}
}

// Conversations returns what each connection brought so far.
func (a *API) Conversations() []Conversation {
	a.mu.Lock()
	defer a.mu.Unlock()
	all := make([]Conversation, 0, len(a.conversations))
	for _, c := range a.conversations {
		copied := *c
		copied.Said, copied.Answers = slices.Clone(c.Said), slices.Clone(c.Answers)
		copied.Cuts, copied.Errors = slices.Clone(c.Cuts), slices.Clone(c.Errors)
		all = append(all, copied)
	}
	return all
}

// Refused returns how many connections had another key.
func (a *API) Refused() int {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.refused
}

// Sample is a sample of the sound of the nth answer, from 1. No two answers have one in common, and
// none is silence.
func Sample(answer, at int) int16 {
	return int16(((answer-1)%mostAnswers+1)*wave + at%wave)
}

// Heard is one run of an answer's sound.
type Heard struct {
	// Answer is which one, from 1.
	Answer int
	// From is the sample it begins with, and Samples how many follow one another.
	From, Samples int
}

// Read tells which answers these samples are, in the order they were heard. A run ends where the
// sound does not go on as it was sent.
func Read(sound []byte) []Heard {
	var runs []Heard
	for ; len(sound) >= bytesPerSample; sound = sound[bytesPerSample:] {
		sample := int(int16(binary.LittleEndian.Uint16(sound)))
		answer, at := sample/wave, sample%wave
		if last := len(runs) - 1; last >= 0 && runs[last].Answer == answer && (runs[last].From+runs[last].Samples)%wave == at {
			runs[last].Samples++
			continue
		}
		runs = append(runs, Heard{Answer: answer, From: at, Samples: 1})
	}
	return runs
}

// ServeHTTP refuses a wrong key as the API does, with the key in its words, and talks otherwise.
func (a *API) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	model := r.URL.Query().Get("model")
	switch {
	case r.Header.Get("Authorization") != "Bearer "+a.key:
		a.mu.Lock()
		a.refused++
		a.mu.Unlock()
		given := strings.TrimPrefix(r.Header.Get("Authorization"), "Bearer ")
		http.Error(w, fmt.Sprintf(`{"error":{"message":"Incorrect API key provided: %s","type":"invalid_request_error","param":null,"code":"invalid_api_key"}}`, given), http.StatusUnauthorized)
		return
	case r.URL.Path != "/v1/realtime" || model == "":
		http.NotFound(w, r)
		return
	}
	socket, err := websocket.Accept(w, r, nil)
	if err != nil {
		return
	}
	defer func() { _ = socket.CloseNow() }()
	socket.SetReadLimit(longestMessage)
	ctx, cancel := context.WithCancel(r.Context())
	defer cancel()
	c := &conversation{api: a, socket: socket, seen: &Conversation{}}
	a.mu.Lock()
	a.conversations = append(a.conversations, c.seen)
	a.mu.Unlock()
	c.talk(ctx, model)
}

type conversation struct {
	api    *API
	socket *websocket.Conn
	// seen is guarded by the API's lock.
	seen *Conversation
	// failed is why no more can be sent.
	failed error
	ids    int

	// input is how many samples came, silent how many of the last ones are silence, and speech the
	// item of what a person says now.
	input, silent int
	speech        string

	// answer is the one that the model gives now. sent holds the samples of each item, for those that
	// came before too.
	answer *answer
	sent   map[string]int
}

type answer struct {
	Answer
	number         int
	response, item string
	samples        int
}

type clientEvent struct {
	Type       string          `json:"type"`
	EventID    string          `json:"event_id"`
	Session    map[string]any  `json:"session"`
	Audio      []byte          `json:"audio"`
	Item       json.RawMessage `json:"item"`
	ResponseID string          `json:"response_id"`
	ItemID     string          `json:"item_id"`
	AudioEndMs uint64          `json:"audio_end_ms"`
}

func (c *conversation) talk(ctx context.Context, model string) {
	c.sent = map[string]int{}
	c.send(ctx, "session.created", map[string]any{"session": map[string]any{"type": "realtime", "object": "realtime.session", "id": c.id("sess"), "model": model}})
	messages := make(chan clientEvent)
	go func() {
		defer close(messages)
		for {
			_, data, err := c.socket.Read(ctx)
			if err != nil {
				return
			}
			var message clientEvent
			// One that cannot be read has no type, which is answered with an error.
			_ = json.Unmarshal(data, &message)
			select {
			case messages <- message:
			case <-ctx.Done():
				return
			}
		}
	}()
	for c.failed == nil {
		if c.answer != nil && c.answer.samples < c.answer.wanted() {
			select {
			case message, ok := <-messages:
				if !ok {
					return
				}
				c.take(ctx, &message)
			default:
				c.say(ctx)
			}
			continue
		}
		message, ok := <-messages
		if !ok {
			return
		}
		c.take(ctx, &message)
	}
}

func (a *answer) wanted() int {
	return int(a.Sound.Milliseconds()) * samplesPerMs
}

func (c *conversation) id(kind string) string {
	c.ids++
	return fmt.Sprintf("%s_%d", kind, c.ids)
}

// send sends the recorded message of this type with these fields in place of its own.
func (c *conversation) send(ctx context.Context, eventType string, fields map[string]any) {
	event := map[string]any{}
	if err := json.Unmarshal(c.api.events[eventType], &event); err != nil {
		panic(fmt.Sprintf("%s is not in the recorded session: %v", eventType, err))
	}
	event["event_id"] = c.id("event")
	for name := range fields {
		if _, ok := event[name]; !ok {
			panic(fmt.Sprintf("%s has no %s in the recorded session", eventType, name))
		}
	}
	maps.Copy(event, fields)
	data, err := json.Marshal(event)
	if err != nil {
		panic(err)
	}
	if err := c.socket.Write(ctx, websocket.MessageText, data); err != nil && c.failed == nil {
		c.failed = err
	}
}

func (c *conversation) note(change func(seen *Conversation)) {
	c.api.mu.Lock()
	defer c.api.mu.Unlock()
	change(c.seen)
}

// refuse answers a message with an error, which names it when it has an event_id.
func (c *conversation) refuse(ctx context.Context, message *clientEvent, code string) {
	c.note(func(seen *Conversation) { seen.Errors = append(seen.Errors, code) })
	var about any
	if message.EventID != "" {
		about = message.EventID
	}
	c.send(ctx, "error", map[string]any{"error": map[string]any{
		"type": "invalid_request_error", "code": code, "message": "The message was not taken.", "param": nil, "event_id": about,
	}})
}

func (c *conversation) take(ctx context.Context, message *clientEvent) {
	switch message.Type {
	case "session.update":
		c.note(func(seen *Conversation) { seen.Setup = message.Session })
		c.send(ctx, "session.updated", map[string]any{"session": message.Session})
	case "input_audio_buffer.append":
		c.hear(ctx, message.Audio)
	case "input_audio_buffer.clear":
		c.speech, c.silent = "", 0
		c.send(ctx, "input_audio_buffer.cleared", nil)
	case "conversation.item.create":
		var item struct {
			Content []struct {
				Text string `json:"text"`
			} `json:"content"`
		}
		if err := json.Unmarshal(message.Item, &item); err != nil || len(item.Content) != 1 {
			c.refuse(ctx, message, "invalid_value")
			return
		}
		c.note(func(seen *Conversation) { seen.Said = append(seen.Said, item.Content[0].Text) })
		c.itemAdded(ctx, map[string]any{"id": c.id("item"), "type": "message", "role": "user", "status": "completed", "content": []any{map[string]any{"type": "input_text", "text": item.Content[0].Text}}})
	case "response.create":
		if c.answer != nil {
			c.refuse(ctx, message, "conversation_already_has_active_response")
			return
		}
		c.begin(ctx)
	case "response.cancel":
		if c.answer == nil || c.answer.response != message.ResponseID {
			c.refuse(ctx, message, "response_cancel_not_active")
			return
		}
		c.end(ctx, "cancelled", map[string]any{"type": "cancelled", "reason": "client_cancelled"})
	case "conversation.item.truncate":
		c.note(func(seen *Conversation) {
			seen.Cuts = append(seen.Cuts, Cut{Item: message.ItemID, HeardMs: message.AudioEndMs})
		})
		samples, known := c.sent[message.ItemID]
		if !known || message.AudioEndMs > uint64(samples/samplesPerMs) {
			c.refuse(ctx, message, "invalid_value")
			return
		}
		c.send(ctx, "conversation.item.truncated", map[string]any{"item_id": message.ItemID, "audio_end_ms": message.AudioEndMs})
	default:
		c.refuse(ctx, message, "invalid_value")
	}
}

// hear finds where a person begins to talk and stops. It stops the answer, and gives one.
func (c *conversation) hear(ctx context.Context, sound []byte) {
	heard := 0
	defer func() { c.note(func(seen *Conversation) { seen.Heard += heard }) }()
	for at := 0; at+1 < len(sound); at += bytesPerSample {
		c.input++
		if sound[at] != 0 || sound[at+1] != 0 {
			c.silent = 0
			heard++
			if c.speech == "" {
				c.speech = c.id("item")
				c.send(ctx, "input_audio_buffer.speech_started", map[string]any{"audio_start_ms": c.input / samplesPerMs, "item_id": c.speech})
				if c.answer != nil {
					c.end(ctx, "cancelled", map[string]any{"type": "cancelled", "reason": "turn_detected"})
				}
			}
			continue
		}
		c.silent++
		if c.speech == "" || c.silent < quiet {
			continue
		}
		item := c.speech
		c.speech = ""
		c.send(ctx, "input_audio_buffer.speech_stopped", map[string]any{"audio_end_ms": c.input / samplesPerMs, "item_id": item})
		c.send(ctx, "input_audio_buffer.committed", map[string]any{"item_id": item})
		c.itemAdded(ctx, map[string]any{"id": item, "type": "message", "role": "user", "status": "completed", "content": []any{map[string]any{"type": "input_audio", "transcript": nil}}})
		if c.answer == nil {
			c.begin(ctx)
		}
	}
}

func (c *conversation) itemAdded(ctx context.Context, item map[string]any) {
	c.send(ctx, "conversation.item.added", map[string]any{"item": item})
	c.send(ctx, "conversation.item.done", map[string]any{"item": item})
}

func (c *conversation) begin(ctx context.Context) {
	a := &answer{response: c.id("resp"), item: c.id("item")}
	c.api.mu.Lock()
	a.Answer = c.api.answers[min(c.api.given, len(c.api.answers)-1)]
	c.api.given++
	a.number = c.api.given
	c.seen.Answers = append(c.seen.Answers, a.item)
	c.api.mu.Unlock()
	c.answer = a
	c.sent[a.item] = 0
	c.send(ctx, "response.created", map[string]any{"response": map[string]any{"object": "realtime.response", "id": a.response, "status": "in_progress", "status_details": nil, "output": []any{}, "usage": nil}})
	c.send(ctx, "response.output_item.added", map[string]any{"response_id": a.response, "item": a.asItem("in_progress")})
	c.send(ctx, "conversation.item.added", map[string]any{"item": a.asItem("in_progress")})
	c.send(ctx, "response.content_part.added", map[string]any{"response_id": a.response, "item_id": a.item})
	c.send(ctx, "response.output_audio_transcript.delta", map[string]any{"response_id": a.response, "item_id": a.item})
}

func (a *answer) asItem(status string) map[string]any {
	return map[string]any{"id": a.item, "type": "message", "status": status, "role": "assistant", "content": []any{}, "phase": "final_answer"}
}

// say sends the next sound of the answer, and its end after the last. It is sent faster than it is
// played, as the API does.
func (c *conversation) say(ctx context.Context) {
	a := c.answer
	count := min(deltaSamples, a.wanted()-a.samples)
	sound := make([]byte, 0, count*bytesPerSample)
	for at := a.samples; at < a.samples+count; at++ {
		sound = binary.LittleEndian.AppendUint16(sound, uint16(Sample(a.number, at)))
	}
	a.samples += count
	c.sent[a.item] = a.samples
	c.send(ctx, "response.output_audio.delta", map[string]any{"response_id": a.response, "item_id": a.item, "delta": base64.StdEncoding.EncodeToString(sound)})
	if a.samples == a.wanted() && !a.Unfinished {
		c.end(ctx, "completed", nil)
	}
}

// end is the end of an answer. One that is stopped has the same last messages.
func (c *conversation) end(ctx context.Context, status string, details map[string]any) {
	a := c.answer
	c.answer = nil
	itemStatus := "completed"
	if status != "completed" {
		itemStatus = "incomplete"
	}
	c.send(ctx, "response.output_audio.done", map[string]any{"response_id": a.response, "item_id": a.item})
	c.send(ctx, "response.output_audio_transcript.done", map[string]any{"response_id": a.response, "item_id": a.item})
	c.send(ctx, "response.content_part.done", map[string]any{"response_id": a.response, "item_id": a.item})
	c.send(ctx, "conversation.item.done", map[string]any{"item": a.asItem(itemStatus)})
	c.send(ctx, "response.output_item.done", map[string]any{"response_id": a.response, "item": a.asItem(itemStatus)})
	var done struct {
		Response map[string]any `json:"response"`
	}
	if err := json.Unmarshal(c.api.events["response.done"], &done); err != nil {
		panic(err)
	}
	done.Response["id"], done.Response["status"], done.Response["output"] = a.response, status, []any{a.asItem(itemStatus)}
	if details != nil {
		done.Response["status_details"] = details
	}
	c.send(ctx, "response.done", map[string]any{"response": done.Response})
	c.send(ctx, "rate_limits.updated", nil)
}
