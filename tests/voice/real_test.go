//go:build linux

package voice_test

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/voice/openai/openaitest"
	bodyv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// The run against the real API is made by hand, since it needs a key and costs money:
//
//	ADAM_VOICE_KEY_FILE=<file with the key> [ADAM_VOICE_MODEL=gpt-realtime-2.1] \
//	    go test -count=1 -v -run 'TestRealAPI' ./tests/voice
//
// It needs espeak-ng and ffmpeg, which make what the person says. What it measured and each message
// but the sound are written below recordDir.
const (
	keyFileEnv = "ADAM_VOICE_KEY_FILE"
	modelEnv   = "ADAM_VOICE_MODEL"
	recordDir  = "/var/tmp/adam-voice"
)

// The limits of a run, from which follows the most it can cost.
const (
	runWithin = 60 * time.Second
	// answerTokens is the longest answer, 50 s of sound at 20 tokens a second.
	answerTokens = 1000
	// inputTokens is above the input of one answer: the instructions, what the person said at 10
	// tokens a second, and the answers before.
	inputTokens = 4000
)

// most is what a run can cost: the answers that it expects and one that the relay ends it at.
func (p price) most() float64 {
	return (expectedAnswers + 1) * (inputTokens*p.audioIn + answerTokens*p.textOut + answerTokens*p.audioOut) / 1e6
}

// talk is one run: the person asks for a long answer and speaks into it.
type talk struct {
	model         string
	first, second []byte
	secondAfter   time.Duration
}

// measured is what a run brought.
type measured struct {
	Model string `json:"model"`
	// From when the person spoke into the answer: how long until the speaker wrote its last of that
	// answer, how long until the API said that speech began, which is the API's share of it, and how
	// long until the brain told the API what was heard. The speaker writes every 5 ms.
	SilentAfterMs   int64    `json:"silent_after_ms"`
	APIOfThatMs     int64    `json:"api_of_that_ms"`
	ToldAfterMs     int64    `json:"told_after_ms"`
	FirstSoundAfter []int64  `json:"first_sound_after_speech_ms"`
	HeardOfTheFirst int      `json:"heard_of_the_first_samples"`
	FirstAnswer     int      `json:"first_answer_samples"`
	SecondAnswer    int      `json:"second_answer_samples"`
	ToldHeardMs     uint64   `json:"told_heard_ms"`
	Usage           []usage  `json:"usage"`
	Statuses        []string `json:"statuses"`
	USD             float64  `json:"usd"`
}

// sizes is how large the file of the speaker was over time.
type sizes struct {
	at   []time.Time
	size []int
}

// reached is when the file first held more than so many bytes, at or after a time.
func (s *sizes) reached(more int, after time.Time) (time.Time, bool) {
	for i, at := range s.at {
		if !at.Before(after) && s.size[i] > more {
			return at, true
		}
	}
	return time.Time{}, false
}

// converse runs one talk against the API behind the relay, and checks what the trial asks: the file of
// the speaker holds the beginning of the first answer and then the second one whole, nothing else, and
// the brain told the API the length of the first part.
func converse(t *testing.T, way attachment, api *relay, key string, with talk) measured {
	t.Helper()
	b := startBody(t, setup{
		way: way, handler: api, key: key,
		instructions: "You talk with a test program. Answer in English, do what you are asked, and say nothing else.",
		model:        &pluginv1.Model{Provider: "openai", Name: with.model, WindowTokens: 128_000, MaxAnswerTokens: answerTokens},
		first:        with.first, second: with.second, secondAfter: with.secondAfter,
	})

	done := make(chan struct{})
	watched := make(chan *sizes)
	go func() {
		s := &sizes{}
		for {
			select {
			case <-done:
				watched <- s
				return
			case <-time.After(2 * time.Millisecond):
			}
			if info, err := os.Stat(b.path("heard")); err == nil && (len(s.size) == 0 || int(info.Size()) != s.size[len(s.size)-1]) {
				s.at, s.size = append(s.at, time.Now()), append(s.size, int(info.Size()))
			}
		}
	}()
	// Both outputs end: the first cut off, the second heard to its end.
	ends := 0
	var last *corev1.End
	b.events("the second answer was played", func(event *bodyv1.Event) bool {
		require.Empty(t, api.record().Stopped)
		if end := event.GetActionEnded(); end != nil {
			ends, last = ends+1, end.GetEnd()
		}
		return ends == 2
	})
	close(done)
	file := <-watched
	require.Equal(t, corev1.Outcome_OUTCOME_DONE, last.GetOutcome(), last)
	b.wait("both answers are over", func() bool {
		answers := api.record().Answers
		return len(answers) == 2 && answers[0].Status != "" && answers[1].Status != ""
	})
	got := api.record()
	require.Empty(t, got.Stopped)

	heard, err := os.ReadFile(b.path("heard"))
	require.NoError(t, err)
	first, second := got.Answers[0].Sound, got.Answers[1].Sound
	// The second answer was heard to its end, so what is before it is what was heard of the first.
	require.Greater(t, len(heard), len(second))
	cut := len(heard) - len(second)
	require.True(t, bytes.Equal(heard[cut:], second), "the speaker's file does not end with the second answer")
	require.Less(t, cut, len(first), "the first answer was not cut off")
	require.True(t, bytes.Equal(heard[:cut], first[:cut]), "the speaker's file does not begin with the first answer")
	require.Len(t, got.Cuts, 1)
	assert.Equal(t, uint64(cut/2/24), got.Cuts[0], "the position that the brain told")
	for _, message := range got.Messages {
		assert.NotEqual(t, "error", message.Type, string(message.Message))
	}
	b.holdsNoKey()

	m := measured{Model: with.model, HeardOfTheFirst: cut / 2, FirstAnswer: len(first) / 2, SecondAnswer: len(second) / 2, ToldHeardMs: got.Cuts[0]}
	for _, a := range got.Answers {
		m.Statuses = append(m.Statuses, a.Status)
	}
	// The person's two turns are what was heard before the first answer's sound and after it.
	var began, deltas []time.Time
	var told time.Time
	for _, message := range got.Messages {
		switch message.Type {
		case "input_audio_buffer.speech_started":
			began = append(began, message.At)
		case "conversation.item.truncate":
			told = message.At
		case "response.output_audio.delta":
			deltas = append(deltas, message.At)
		}
	}
	require.Len(t, began, 2, "the API heard two turns")
	require.NotEmpty(t, deltas)
	var spokeInto, endOfFirst, endOfSecond time.Time
	for _, s := range got.Spoken {
		if s.From.Before(deltas[0]) {
			endOfFirst = s.To
			continue
		}
		if spokeInto.IsZero() {
			spokeInto = s.From
		}
		endOfSecond = s.To
	}
	require.False(t, spokeInto.IsZero())
	require.False(t, endOfFirst.IsZero())
	silent, ok := file.reached(cut-1, spokeInto)
	require.True(t, ok)
	m.SilentAfterMs = silent.Sub(spokeInto).Milliseconds()
	m.APIOfThatMs = began[1].Sub(spokeInto).Milliseconds()
	m.ToldAfterMs = told.Sub(spokeInto).Milliseconds()
	for _, turn := range []struct {
		end  time.Time
		more int
	}{{endOfFirst, 0}, {endOfSecond, cut}} {
		sound, ok := file.reached(turn.more, turn.end)
		require.True(t, ok)
		m.FirstSoundAfter = append(m.FirstSoundAfter, sound.Sub(turn.end).Milliseconds())
	}
	return m
}

// cost adds up what the answers of a run used. A run whose use did not all come back counts with the
// most it could cost.
func cost(got record, p price) (float64, string) {
	if !got.Opened || (len(got.Answers) == 0 && strings.HasPrefix(got.Stopped, "the API gave no conversation")) {
		return 0, got.Stopped
	}
	total := 0.0
	for _, a := range got.Answers {
		if a.Usage == nil {
			return p.most(), "the use of an answer did not come back"
		}
		total += p.cost(*a.Usage)
	}
	if len(got.Answers) == 0 {
		return p.most(), "no use came back"
	}
	return total, got.Stopped
}

// paid runs a talk whose cost goes into the ledger, whether it passes or not.
func paid(t *testing.T, ledger string, way attachment, api *relay, key string, with talk) measured {
	t.Helper()
	p, known := prices[with.model]
	require.True(t, known, "no price of %s", with.model)
	run := time.Now().UTC().Format("20060102T150405") + "-" + rand.Text()[:6]
	require.NoError(t, reserve(ledger, entry{Run: run, Model: with.model, Most: p.most()}))
	var usd float64
	// Runs after the body's processes ended, so that nothing more can come.
	t.Cleanup(func() {
		got := api.record()
		spentNow, note := cost(got, p)
		assert.NoError(t, appendEntry(ledger, entry{Run: run, Model: with.model, Most: p.most(), Spent: &spentNow, Note: note}))
		total, err := spent(ledger)
		assert.NoError(t, err)
		t.Logf("this run cost %.4f USD, all runs %.4f USD (%s)", spentNow, total, note)
		lines := &bytes.Buffer{}
		for _, message := range got.Messages {
			assert.NoError(t, json.NewEncoder(lines).Encode(message))
		}
		assert.NoError(t, os.WriteFile(filepath.Join(filepath.Dir(ledger), run+".messages.jsonl"), lines.Bytes(), 0o600))
	})
	m := converse(t, way, api, key, with)
	usd, _ = cost(api.record(), p)
	m.USD = usd
	for _, a := range api.record().Answers {
		require.NotNil(t, a.Usage, "the use of an answer did not come back")
		m.Usage = append(m.Usage, *a.Usage)
	}
	result, err := json.MarshalIndent(m, "", "  ")
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(filepath.Join(filepath.Dir(ledger), run+".json"), result, 0o600))
	t.Logf("measured:\n%s", result)
	return m
}

// say makes a recording of a text with espeak-ng: what a person says is made, and is nobody's voice.
func say(t *testing.T, text string) []byte {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), within)
	defer cancel()
	wave, err := exec.CommandContext(ctx, "espeak-ng", "-v", "en-us", "-s", "150", "--stdout", text).Output()
	require.NoError(t, err)
	convert := exec.CommandContext(ctx, "ffmpeg", "-loglevel", "error", "-i", "pipe:0", "-f", "s16le", "-ar", "24000", "-ac", "1", "pipe:1")
	convert.Stdin = bytes.NewReader(wave)
	sound, err := convert.Output()
	require.NoError(t, err)
	return trimmed(sound)
}

// trimmed leaves out the silence before and after, so that the times of speech are those of its file.
func trimmed(sound []byte) []byte {
	quiet := func(at int) bool {
		sample := int(int16(binary.LittleEndian.Uint16(sound[at:])))
		return sample > -loud && sample < loud
	}
	from, to := 0, len(sound)&^1
	for from < to && quiet(from) {
		from += 2
	}
	for to > from && quiet(to-2) {
		to -= 2
	}
	return sound[from:to]
}

// afterSilence puts so much silence before a recording: the brain has its conversation by then.
func afterSilence(sound []byte, silence time.Duration) []byte {
	return append(make([]byte, 2*samples(silence)), sound...)
}

func TestRealAPI_NewSpeechCutsTheAnswerOffAndTheBrainKnowsWhere(t *testing.T) {
	keyFile := os.Getenv(keyFileEnv)
	if keyFile == "" {
		t.Skip(keyFileEnv + " is not set")
	}
	content, err := os.ReadFile(keyFile)
	require.NoError(t, err)
	key := strings.TrimSpace(string(content))
	require.NotEmpty(t, key)
	model := os.Getenv(modelEnv)
	if model == "" {
		model = "gpt-realtime-2.1-mini"
	}

	api := newRelay("wss://api.openai.com/v1", &tls.Config{MinVersion: tls.VersionTLS12}, runWithin, answerTokens)
	paid(t, filepath.Join(recordDir, "ledger.jsonl"), asPlugin, api, key, talk{
		model:       model,
		first:       afterSilence(say(t, "Please count slowly from one to thirty."), 2*time.Second),
		second:      say(t, "Stop counting. What colour is a clear sky? Answer in one short sentence."),
		secondAfter: 3 * time.Second,
	})
}

// The run against the real API, run against the fake one: what it checks and what it writes down hold
// before money is spent.
func TestRealAPIRun_GoesThroughAgainstTheFakeAPI(t *testing.T) {
	t.Parallel()
	attachments(t, func(t *testing.T, way attachment) {
		fake := openaitest.New(apiKey, openaitest.Answer{Sound: 20 * time.Second}, openaitest.Answer{Sound: 2 * time.Second})
		server := httptest.NewTLSServer(fake)
		t.Cleanup(server.Close)
		trusted := x509.NewCertPool()
		trusted.AddCert(server.Certificate())
		api := newRelay("wss://"+server.Listener.Addr().String()+"/v1", &tls.Config{RootCAs: trusted, MinVersion: tls.VersionTLS12}, runWithin, answerTokens)
		ledger := filepath.Join(t.TempDir(), "ledger.jsonl")
		spoken := bytes.Repeat([]byte{0x01, 0x02}, samples(speech))

		m := paid(t, ledger, way, api, apiKey, talk{model: "gpt-realtime-2.1", first: afterSilence(spoken, time.Second), second: spoken, secondAfter: time.Second})

		assert.Equal(t, 20*openaitest.Rate, m.FirstAnswer, fmt.Sprintf("%+v", m))
		assert.Positive(t, m.USD)
		total, err := spent(ledger)
		require.NoError(t, err)
		assert.InDelta(t, prices["gpt-realtime-2.1"].most(), total, 1e-9, "until the run ends, the ledger holds the most")
	})
}
