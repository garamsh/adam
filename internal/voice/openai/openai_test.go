package openai_test

import (
	"context"
	"encoding/base64"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/coder/websocket"
	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/modelapi"
	"github.com/garamsh/adam/internal/voice"
	"github.com/garamsh/adam/internal/voice/openai"
	"github.com/garamsh/adam/internal/voice/openai/openaitest"
)

// apiKey is not a key of anything.
const apiKey = "test-key-that-must-not-leak"

var setup = voice.Setup{Model: "talker", Instructions: "Be brief.", MaxAnswerTokens: 300}

// open opens a conversation with the fake.
func open(t *testing.T, fake *openaitest.API, setup voice.Setup) voice.Conversation {
	t.Helper()
	server := httptest.NewServer(fake)
	t.Cleanup(server.Close)
	conversation, err := openai.NewAPI(apiKey, http.DefaultClient, server.URL+"/v1").Open(t.Context(), setup)
	require.NoError(t, err)
	t.Cleanup(conversation.Close)
	return conversation
}

func send(t *testing.T, conversation voice.Conversation, commands ...voice.Command) {
	t.Helper()
	for _, command := range commands {
		require.NoError(t, conversation.Send(t.Context(), command))
	}
}

// next returns the next event that is not sound of an answer, and the samples of the sound before it.
func next(t *testing.T, conversation voice.Conversation) (voice.Event, []byte) {
	t.Helper()
	var sound []byte
	for {
		event, err := conversation.Next(t.Context())
		require.NoError(t, err)
		piece, ok := event.(voice.AnswerSound)
		if !ok {
			return event, sound
		}
		sound = append(sound, piece.Samples...)
	}
}

// person is speech of this length and the silence after it.
func person(length time.Duration) voice.Heard {
	speech := strings.Repeat("\x01\x02", int(length.Milliseconds())*voice.Rate/1000)
	return voice.Heard{Samples: append([]byte(speech), make([]byte, voice.Rate*2)...)}
}

func TestOpen_SetsTheConversationUp(t *testing.T) {
	t.Parallel()
	fake := openaitest.New(apiKey, openaitest.Answer{})
	open(t, fake, setup)
	unlimited := setup
	unlimited.MaxAnswerTokens = 4097
	open(t, fake, unlimited)

	format := map[string]any{"type": "audio/pcm", "rate": 24_000.}
	wanted := map[string]any{
		"type": "realtime", "output_modalities": []any{"audio"}, "instructions": "Be brief.", "max_output_tokens": 300.,
		"audio": map[string]any{
			"input":  map[string]any{"format": format, "turn_detection": map[string]any{"type": "server_vad", "create_response": true, "interrupt_response": true}},
			"output": map[string]any{"format": format},
		},
	}
	talks := fake.Conversations()
	require.Len(t, talks, 2)
	assert.Equal(t, wanted, talks[0].Setup)
	assert.Equal(t, "inf", talks[1].Setup["max_output_tokens"], "the API takes no number above 4096")
}

func TestConversation_SpeechIsAnsweredWithSound(t *testing.T) {
	t.Parallel()
	fake := openaitest.New(apiKey, openaitest.Answer{Sound: 250 * time.Millisecond})
	conversation := open(t, fake, setup)

	send(t, conversation, person(300*time.Millisecond))

	began, _ := next(t, conversation)
	assert.Equal(t, voice.SpeechBegan{}, began)
	over, _ := next(t, conversation)
	assert.Equal(t, voice.SpeechEnded{}, over)
	answer, _ := next(t, conversation)
	require.IsType(t, voice.AnswerBegan{}, answer)
	id := answer.(voice.AnswerBegan).Answer
	soundEnded, sound := next(t, conversation)
	assert.Equal(t, []openaitest.Heard{{Answer: 1, Samples: 6000}}, openaitest.Read(sound))
	assert.Equal(t, voice.SoundEnded{Answer: id, Item: fake.Conversations()[0].Answers[0]}, soundEnded)
	ended, _ := next(t, conversation)
	assert.Equal(t, voice.AnswerEnded{Answer: id, Outcome: voice.OutcomeDone, Use: &voice.Use{Input: 68, CacheRead: 64, Output: 121}}, ended)
	assert.Equal(t, 7200, fake.Conversations()[0].Heard)
}

func TestConversation_AnAnswerIsStoppedBySpeechAndByTheBrain(t *testing.T) {
	t.Parallel()
	fake := openaitest.New(apiKey, openaitest.Answer{Sound: 200 * time.Millisecond, Unfinished: true})
	conversation := open(t, fake, setup)
	send(t, conversation, voice.Said{Text: "Tell me."}, voice.Answer{})
	first, _ := next(t, conversation)
	require.IsType(t, voice.AnswerBegan{}, first)

	send(t, conversation, person(100*time.Millisecond))

	for _, wanted := range []voice.Event{voice.SpeechBegan{}, voice.SoundEnded{}, voice.AnswerEnded{}, voice.SpeechEnded{}} {
		event, _ := next(t, conversation)
		require.IsType(t, wanted, event)
		if ended, ok := event.(voice.AnswerEnded); ok {
			assert.Equal(t, first.(voice.AnswerBegan).Answer, ended.Answer)
			assert.Equal(t, voice.OutcomeStopped, ended.Outcome)
		}
	}
	second, _ := next(t, conversation)
	require.IsType(t, voice.AnswerBegan{}, second)

	send(t, conversation, voice.StopAnswer(second.(voice.AnswerBegan)))

	event, _ := next(t, conversation)
	require.IsType(t, voice.SoundEnded{}, event)
	event, _ = next(t, conversation)
	require.IsType(t, voice.AnswerEnded{}, event)
	assert.Equal(t, voice.OutcomeStopped, event.(voice.AnswerEnded).Outcome)
	talk := fake.Conversations()[0]
	assert.Equal(t, []string{"Tell me."}, talk.Said)
	assert.Empty(t, talk.Errors)
}

func TestConversation_SaysHowMuchWasHeardAndForgetsWhatWasNotAnswered(t *testing.T) {
	t.Parallel()
	fake := openaitest.New(apiKey, openaitest.Answer{Sound: 200 * time.Millisecond})
	conversation := open(t, fake, setup)
	send(t, conversation, voice.Answer{})
	for {
		if event, _ := next(t, conversation); assert.ObjectsAreEqual(voice.OutcomeDone, outcome(event)) {
			break
		}
	}
	item := fake.Conversations()[0].Answers[0]

	// Speech that is forgotten before it is over is not answered. The answer that is asked for after it
	// is the next one.
	speech := voice.Heard{Samples: person(100 * time.Millisecond).Samples[:4800]}
	send(t, conversation, voice.CutOff{Item: item, HeardMs: 120}, speech, voice.Forget{}, voice.Heard{Samples: make([]byte, voice.Rate*2)}, voice.Answer{})

	began, _ := next(t, conversation)
	assert.Equal(t, voice.SpeechBegan{}, began)
	event, _ := next(t, conversation)
	assert.IsType(t, voice.AnswerBegan{}, event)
	talk := fake.Conversations()[0]
	assert.Equal(t, []openaitest.Cut{{Item: item, HeardMs: 120}}, talk.Cuts)
	assert.Empty(t, talk.Errors)
	assert.Len(t, talk.Answers, 2)
}

func outcome(event voice.Event) any {
	if ended, ok := event.(voice.AnswerEnded); ok {
		return ended.Outcome
	}
	return nil
}

func TestConversation_ARefusalSaysWhetherItIsOfAnAnswer(t *testing.T) {
	t.Parallel()
	fake := openaitest.New(apiKey, openaitest.Answer{Sound: 100 * time.Millisecond, Unfinished: true})
	conversation := open(t, fake, setup)

	send(t, conversation, voice.CutOff{Item: "nothing", HeardMs: 1}, voice.Answer{}, voice.Answer{})

	refused, _ := next(t, conversation)
	assert.Equal(t, voice.Refused{Reason: "invalid_request_error invalid_value"}, refused)
	began, _ := next(t, conversation)
	assert.IsType(t, voice.AnswerBegan{}, began)
	refused, _ = next(t, conversation)
	assert.Equal(t, voice.Refused{Answer: true, Reason: "invalid_request_error conversation_already_has_active_response"}, refused)
}

func failure(t *testing.T, err error) *voice.Failure {
	t.Helper()
	var failure *voice.Failure
	require.ErrorAs(t, err, &failure)
	assert.NotContains(t, err.Error(), apiKey)
	return failure
}

// The fake says the key that it refuses, as the API does.
func TestOpen_ARefusedKeyIsForAPersonAndNotInTheReason(t *testing.T) {
	t.Parallel()
	fake := openaitest.New("another", openaitest.Answer{})
	server := httptest.NewServer(fake)
	defer server.Close()

	_, err := openai.NewAPI(apiKey, http.DefaultClient, server.URL+"/v1").Open(t.Context(), setup)

	refused := failure(t, err)
	assert.Equal(t, voice.FailureNeedsPerson, refused.Kind)
	assert.Contains(t, refused.Reason, "refused the key")
	assert.Equal(t, 1, fake.Refused())
}

func TestOpen_AStatusSaysWhetherItMayGoAwayByItself(t *testing.T) {
	t.Parallel()
	for status, kind := range map[int]voice.FailureKind{
		http.StatusTooManyRequests: voice.FailureRetry, http.StatusInternalServerError: voice.FailureRetry,
		http.StatusNotFound: voice.FailureNeedsPerson, http.StatusBadRequest: voice.FailureNeedsPerson,
	} {
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(status) }))
		_, err := openai.NewAPI(apiKey, http.DefaultClient, server.URL).Open(t.Context(), setup)
		server.Close()
		assert.Equal(t, kind, failure(t, err).Kind, "status %d", status)
	}
	_, err := openai.NewAPI(apiKey, http.DefaultClient, "http://127.0.0.1:1").Open(t.Context(), setup)
	assert.Equal(t, &voice.Failure{Kind: voice.FailureRetry, Reason: "the API cannot be reached"}, failure(t, err))
}

type transport func(*http.Request) (*http.Response, error)

func (t transport) RoundTrip(r *http.Request) (*http.Response, error) { return t(r) }

func TestOpen_AnAddressThatTheBoxMayNotReachIsForAPerson(t *testing.T) {
	t.Parallel()
	client := &http.Client{Transport: transport(func(*http.Request) (*http.Response, error) { return nil, modelapi.ErrGatewayRefused })}

	_, err := openai.NewAPI(apiKey, client, "http://voice.test").Open(t.Context(), setup)

	refused := failure(t, err)
	assert.Equal(t, voice.FailureNeedsPerson, refused.Kind)
	assert.Contains(t, refused.Reason, "private_hosts")
}

func TestOpen_GivesUpWithItsCaller(t *testing.T) {
	t.Parallel()
	ctx, cancel := context.WithCancel(t.Context())
	client := &http.Client{Transport: transport(func(r *http.Request) (*http.Response, error) {
		cancel()
		select {
		case <-r.Context().Done():
			return nil, r.Context().Err()
		case <-time.After(10 * time.Second):
			return nil, errors.New("the request goes on without its caller")
		}
	})}
	began := time.Now()

	_, err := openai.NewAPI(apiKey, client, "http://voice.test").Open(ctx, setup)

	assert.Equal(t, voice.FailureRetry, failure(t, err).Kind)
	assert.Less(t, time.Since(began), 10*time.Second)
}

func TestOpen_DoesNotTakeTheKeyToAnotherAddress(t *testing.T) {
	t.Parallel()
	asked := make(chan string, 1)
	elsewhere := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) { asked <- r.Header.Get("Authorization") }))
	defer elsewhere.Close()
	server := httptest.NewServer(http.RedirectHandler(elsewhere.URL, http.StatusTemporaryRedirect))
	defer server.Close()

	_, err := openai.NewAPI(apiKey, http.DefaultClient, server.URL).Open(t.Context(), setup)

	assert.Equal(t, voice.FailureNeedsPerson, failure(t, err).Kind)
	assert.Empty(t, asked)
}

// What the API says before the conversation is set up is a refusal. Its words are not passed on.
func TestOpen_ARefusedSetupIsForAPerson(t *testing.T) {
	t.Parallel()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		socket, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		defer func() { _ = socket.CloseNow() }()
		_ = socket.Write(r.Context(), websocket.MessageText, []byte(`{"type":"session.created"}`))
		_, _, _ = socket.Read(r.Context())
		_ = socket.Write(r.Context(), websocket.MessageText, []byte(`{"type":"error","error":{"type":"invalid_request_error","code":"Bearer `+apiKey+`","message":"`+apiKey+`"}}`))
		_, _, _ = socket.Read(r.Context())
	}))
	defer server.Close()

	_, err := openai.NewAPI(apiKey, http.DefaultClient, server.URL).Open(t.Context(), setup)

	refused := failure(t, err)
	assert.Equal(t, voice.FailureNeedsPerson, refused.Kind)
	assert.Equal(t, "the API refused the conversation: invalid_request_error", refused.Reason)
}

// afterSetup is an API that sets a conversation up, says these messages and then does this alone.
func afterSetup(then func(), messages ...string) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		socket, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		defer func() { _ = socket.CloseNow() }()
		_ = socket.Write(r.Context(), websocket.MessageText, []byte(`{"type":"session.created"}`))
		_, _, _ = socket.Read(r.Context())
		for _, message := range append([]string{`{"type":"session.updated"}`}, messages...) {
			_ = socket.Write(r.Context(), websocket.MessageText, []byte(message))
		}
		then()
	})
}

func TestConversation_TakesALongPieceOfSoundAndAnAnswerThatReachedItsLimit(t *testing.T) {
	t.Parallel()
	sound := strings.Repeat("\x01\x02", 10*voice.Rate)
	server := httptest.NewServer(afterSetup(func() {},
		`{"type":"response.output_audio.delta","response_id":"r","item_id":"i","content_index":1,"delta":"`+base64.StdEncoding.EncodeToString([]byte(sound))+`"}`,
		`{"type":"response.done","response":{"id":"r","status":"incomplete","status_details":{"type":"incomplete","reason":"max_output_tokens"}}}`))
	defer server.Close()
	conversation, err := openai.NewAPI(apiKey, http.DefaultClient, server.URL).Open(t.Context(), setup)
	require.NoError(t, err)
	defer conversation.Close()

	event, err := conversation.Next(t.Context())
	require.NoError(t, err)
	assert.True(t, assert.ObjectsAreEqual(voice.AnswerSound{Answer: "r", Item: "i", Part: 1, Samples: []byte(sound)}, event))
	event, err = conversation.Next(t.Context())
	require.NoError(t, err)
	assert.Equal(t, voice.AnswerEnded{Answer: "r", Outcome: voice.OutcomeDone}, event, "what there is of it is played")
}

func TestConversation_IsOverWhenTheConnectionBreaks(t *testing.T) {
	t.Parallel()
	server := httptest.NewServer(afterSetup(func() {}))
	defer server.Close()
	conversation, err := openai.NewAPI(apiKey, http.DefaultClient, server.URL).Open(t.Context(), setup)
	require.NoError(t, err)
	defer conversation.Close()

	_, err = conversation.Next(t.Context())

	assert.Equal(t, voice.FailureRetry, failure(t, err).Kind)
}

// pipes is a network of this process alone, for a test whose clock is its own.
type pipes chan net.Conn

func (p pipes) Accept() (net.Conn, error) {
	conn, ok := <-p
	if !ok {
		return nil, net.ErrClosed
	}
	return conn, nil
}
func (p pipes) Close() error   { return nil }
func (p pipes) Addr() net.Addr { return &net.UnixAddr{} }

// cable is a connection that takes all that is written, and carries it until it is cut.
type cable struct {
	net.Conn
	cut atomic.Bool
}

func (c *cable) Write(data []byte) (int, error) {
	if c.cut.Load() {
		return len(data), nil
	}
	return c.Conn.Write(data)
}

func TestConversation_IsOverWhenTheOtherEndIsGoneWithoutAWord(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		network := make(pipes)
		gone := make(chan struct{})
		server := &http.Server{Handler: afterSetup(func() { <-gone })}
		served := make(chan error, 1)
		go func() { served <- server.Serve(network) }()
		way := &cable{}
		client := &http.Client{Transport: &http.Transport{DialContext: func(context.Context, string, string) (net.Conn, error) {
			ours, theirs := net.Pipe()
			network <- theirs
			way.Conn = ours
			return way, nil
		}}}
		conversation, err := openai.NewAPI(apiKey, client, "http://voice.test").Open(t.Context(), setup)
		require.NoError(t, err)
		way.cut.Store(true)
		began := time.Now()

		_, err = conversation.Next(t.Context())

		assert.Equal(t, voice.FailureRetry, failure(t, err).Kind)
		assert.LessOrEqual(t, time.Since(began), 40*time.Second)
		conversation.Close()
		close(gone)
		close(network)
		<-served
	})
}
