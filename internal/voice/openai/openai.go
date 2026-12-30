// Package openai talks to a model of OpenAI's Realtime API over a WebSocket.
//
// The messages are those of https://developers.openai.com/api/reference/resources/realtime/client-events
// and https://developers.openai.com/api/reference/resources/realtime/server-events, and how they go
// together is on https://developers.openai.com/api/docs/guides/realtime-conversations.
package openai

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/coder/websocket"

	"github.com/garamsh/adam/internal/modelapi"
	"github.com/garamsh/adam/internal/voice"
)

// Provider is the name under which a spec lists the models of this package.
const Provider = "openai"

const (
	defaultBaseURL = "https://api.openai.com/v1"
	// openWithin is how long the API has until a conversation is set up.
	openWithin = 30 * time.Second
	// aliveEvery is how often the API is asked whether it is there still, and how long it has to say so.
	aliveEvery = 20 * time.Second
	// longestMessage is above any that the API sends.
	longestMessage = 32 << 20
	// mostAnswerTokens is the highest number that max_output_tokens takes. Above it is "inf" only.
	mostAnswerTokens = 4096
)

type api struct {
	key     string
	client  *http.Client
	baseURL string
}

// NewAPI returns the API for a key. The connections go through client, to baseURL when it is not
// empty.
func NewAPI(key string, client *http.Client, baseURL string) voice.API {
	if baseURL == "" {
		baseURL = defaultBaseURL
	}
	return &api{key: key, client: modelapi.WithoutRedirects(client), baseURL: strings.TrimSuffix(baseURL, "/")}
}

type conversation struct {
	socket *websocket.Conn
	over   context.CancelFunc
}

func (a *api) Open(ctx context.Context, setup voice.Setup) (voice.Conversation, error) {
	ctx, cancel := context.WithTimeout(ctx, openWithin)
	defer cancel()
	socket, response, err := websocket.Dial(ctx, a.baseURL+"/realtime?model="+url.QueryEscape(setup.Model), &websocket.DialOptions{
		HTTPClient: a.client,
		HTTPHeader: http.Header{"Authorization": {"Bearer " + a.key}},
	})
	if err != nil {
		return nil, notOpened(err, response)
	}
	socket.SetReadLimit(longestMessage)
	c := &conversation{socket: socket}
	if err := c.setUp(ctx, setup); err != nil {
		_ = socket.CloseNow()
		return nil, err
	}
	alive, over := context.WithCancel(context.Background())
	c.over = over
	go c.watch(alive)
	return c, nil
}

// notOpened says what to do about a connection that was not made. What the API says in words may name
// the key.
func notOpened(err error, response *http.Response) error {
	if errors.Is(err, modelapi.ErrGatewayRefused) {
		return &voice.Failure{Kind: voice.FailureNeedsPerson, Reason: "the box's gateway blocked the API's address: look at the hosts and private_hosts of the brain's box"}
	}
	if response == nil {
		return &voice.Failure{Reason: "the API cannot be reached"}
	}
	status := response.StatusCode
	switch {
	case status == http.StatusUnauthorized || status == http.StatusForbidden:
		return &voice.Failure{Kind: voice.FailureNeedsPerson, Reason: fmt.Sprintf("the API refused the key: status %d", status)}
	case status == http.StatusRequestTimeout, status == http.StatusConflict, status == http.StatusTooManyRequests, status >= http.StatusInternalServerError:
		return &voice.Failure{Reason: fmt.Sprintf("the API gives no conversation now: status %d", status)}
	}
	return &voice.Failure{Kind: voice.FailureNeedsPerson, Reason: fmt.Sprintf("the API refused the conversation: status %d", status)}
}

// setUp waits for the conversation and says how it is to be. The API stops its answer by itself when
// the person begins to talk, and answers when the person stops.
func (c *conversation) setUp(ctx context.Context, setup voice.Setup) error {
	if err := c.await(ctx, "session.created"); err != nil {
		return err
	}
	var most any = "inf"
	if setup.MaxAnswerTokens <= mostAnswerTokens {
		most = setup.MaxAnswerTokens
	}
	format := soundFormat{Type: "audio/pcm", Rate: voice.Rate}
	err := c.write(ctx, sessionUpdate{Type: "session.update", Session: sessionSetup{
		Type:             "realtime",
		OutputModalities: []string{"audio"},
		Instructions:     setup.Instructions,
		MaxOutputTokens:  most,
		Audio: audioSetup{
			Input:  inputSetup{Format: format, TurnDetection: turnDetection{Type: "server_vad", CreateResponse: true, InterruptResponse: true}},
			Output: outputSetup{Format: format},
		},
	}})
	if err != nil {
		return err
	}
	return c.await(ctx, "session.updated")
}

// await reads up to an event of this type. An error before it is the API's refusal.
func (c *conversation) await(ctx context.Context, eventType string) error {
	for {
		event, err := c.read(ctx)
		if err != nil {
			return err
		}
		if event.Type == eventType {
			return nil
		}
		if event.Type == "error" {
			failure := &voice.Failure{Reason: "the API gives no conversation now: " + event.Error.reason()}
			if event.Error.Type == "invalid_request_error" {
				failure = &voice.Failure{Kind: voice.FailureNeedsPerson, Reason: "the API refused the conversation: " + event.Error.reason()}
			}
			return failure
		}
	}
}

// watch ends a connection whose other end is gone.
func (c *conversation) watch(ctx context.Context) {
	ticker := time.NewTicker(aliveEvery)
	defer ticker.Stop()
	for {
		select {
		case <-ticker.C:
		case <-ctx.Done():
			return
		}
		within, cancel := context.WithTimeout(ctx, aliveEvery)
		err := c.socket.Ping(within)
		cancel()
		if err != nil {
			_ = c.socket.CloseNow()
			return
		}
	}
}

func (c *conversation) Close() {
	c.over()
	_ = c.socket.CloseNow()
}

func (c *conversation) read(ctx context.Context) (*serverEvent, error) {
	_, data, err := c.socket.Read(ctx)
	if err != nil {
		return nil, &voice.Failure{Reason: "the connection to the API broke"}
	}
	event := &serverEvent{}
	if err := json.Unmarshal(data, event); err != nil {
		return nil, &voice.Failure{Reason: "a message of the API cannot be read"}
	}
	return event, nil
}

func (c *conversation) write(ctx context.Context, message any) error {
	data, err := json.Marshal(message)
	if err != nil {
		return fmt.Errorf("encode a message: %w", err)
	}
	if err := c.socket.Write(ctx, websocket.MessageText, data); err != nil {
		return &voice.Failure{Reason: "the connection to the API broke"}
	}
	return nil
}

func (c *conversation) Next(ctx context.Context) (voice.Event, error) {
	for {
		event, err := c.read(ctx)
		if err != nil {
			return nil, err
		}
		if known, err := eventOf(event); known != nil || err != nil {
			return known, err
		}
	}
}

// eventOf returns nil for what the brain does not need, such as the transcript of an answer.
func eventOf(e *serverEvent) (voice.Event, error) {
	switch e.Type {
	case "input_audio_buffer.speech_started":
		return voice.SpeechBegan{}, nil
	case "input_audio_buffer.speech_stopped":
		return voice.SpeechEnded{}, nil
	case "response.created":
		return voice.AnswerBegan{Answer: e.Response.ID}, nil
	case "response.output_audio.delta":
		samples, err := base64.StdEncoding.DecodeString(e.Delta)
		if err != nil {
			return nil, &voice.Failure{Reason: "a message of the API cannot be read"}
		}
		return voice.AnswerSound{Answer: e.ResponseID, Item: e.ItemID, Part: e.ContentIndex, Samples: samples}, nil
	case "response.output_audio.done":
		return voice.SoundEnded{Answer: e.ResponseID, Item: e.ItemID, Part: e.ContentIndex}, nil
	case "response.done":
		return answerEnded(&e.Response), nil
	case "error":
		return voice.Refused{Answer: e.Error.EventID == askedForAnswer, Reason: e.Error.reason()}, nil
	}
	return nil, nil
}

func answerEnded(r *response) voice.AnswerEnded {
	ended := voice.AnswerEnded{Answer: r.ID}
	switch r.Status {
	case "completed", "incomplete":
		ended.Outcome = voice.OutcomeDone
	case "cancelled":
		ended.Outcome = voice.OutcomeStopped
	default:
		ended.Outcome = voice.OutcomeFailed
		ended.Reason = r.StatusDetails.Error.reason()
	}
	if u := r.Usage; u != nil {
		cached := min(u.InputTokenDetails.CachedTokens, u.InputTokens)
		ended.Use = &voice.Use{Input: u.InputTokens - cached, CacheRead: cached, Output: u.OutputTokens}
	}
	return ended
}

func (c *conversation) Send(ctx context.Context, command voice.Command) error {
	switch command := command.(type) {
	case voice.Heard:
		return c.write(ctx, appendAudio{Type: "input_audio_buffer.append", Audio: command.Samples})
	case voice.Forget:
		return c.write(ctx, clientEvent{Type: "input_audio_buffer.clear"})
	case voice.Said:
		return c.write(ctx, createItem{Type: "conversation.item.create", Item: item{
			Type: "message", Role: "user", Content: []content{{Type: "input_text", Text: command.Text}},
		}})
	case voice.Answer:
		return c.write(ctx, clientEvent{Type: "response.create", EventID: askedForAnswer})
	case voice.StopAnswer:
		return c.write(ctx, cancelResponse{Type: "response.cancel", ResponseID: command.Answer})
	case voice.CutOff:
		return c.write(ctx, truncateItem{Type: "conversation.item.truncate", ItemID: command.Item, ContentIndex: command.Part, AudioEndMs: command.HeardMs})
	}
	return fmt.Errorf("the API has no message for a %T", command)
}
