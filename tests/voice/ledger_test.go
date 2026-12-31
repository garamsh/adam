//go:build linux

package voice_test

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

// budget is the most that all runs against the real API may cost together, in US dollars. The API's
// own limit does not stop at once, so the runs stop themselves.
const budget = 1.5

var errOverBudget = errors.New("the run could cost more than what is left")

// entry is one line of the ledger: a run that begins holds the most it can cost, and one that ended
// what it did cost.
type entry struct {
	Run   string   `json:"run"`
	Model string   `json:"model"`
	Most  float64  `json:"most_usd"`
	Spent *float64 `json:"spent_usd,omitempty"`
	Note  string   `json:"note,omitempty"`
}

// spent adds up a ledger. A run without its end counts with the most it could cost.
func spent(path string) (float64, error) {
	content, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return 0, nil
	}
	if err != nil {
		return 0, err
	}
	runs := map[string]float64{}
	for lines := bufio.NewScanner(bytes.NewReader(content)); lines.Scan(); {
		var e entry
		if err := json.Unmarshal(lines.Bytes(), &e); err != nil {
			return 0, fmt.Errorf("a line of the ledger cannot be read: %w", err)
		}
		if e.Spent != nil {
			runs[e.Run] = *e.Spent
		} else {
			runs[e.Run] = e.Most
		}
	}
	total := 0.0
	for _, usd := range runs {
		total += usd
	}
	return total, nil
}

// reserve writes that a run begins, unless it could take the ledger above the budget.
func reserve(path string, e entry) error {
	total, err := spent(path)
	if err != nil {
		return err
	}
	if total+e.Most > budget {
		return fmt.Errorf("%w: %.4f spent, at most %.4f more, %.2f in all", errOverBudget, total, e.Most, budget)
	}
	return appendEntry(path, e)
}

func appendEntry(path string, e entry) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	line, err := json.Marshal(e)
	if err != nil {
		return err
	}
	file, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	_, err = file.Write(append(line, '\n'))
	return errors.Join(err, file.Sync(), file.Close())
}

// price is what 1M tokens cost in US dollars, as https://developers.openai.com/api/docs/pricing said
// on 2027-01-01.
type price struct{ textIn, textCached, textOut, audioIn, audioCached, audioOut float64 }

var prices = map[string]price{
	"gpt-realtime-2.1":      {textIn: 4, textCached: 0.40, textOut: 24, audioIn: 32, audioCached: 0.40, audioOut: 64},
	"gpt-realtime-2.1-mini": {textIn: 0.60, textCached: 0.06, textOut: 2.40, audioIn: 10, audioCached: 0.30, audioOut: 20},
}

// usage is the use of one answer, as `response.done` says it.
type usage struct {
	Input        int `json:"input_tokens"`
	Output       int `json:"output_tokens"`
	InputDetails struct {
		Text   int `json:"text_tokens"`
		Audio  int `json:"audio_tokens"`
		Cached struct {
			Text  int `json:"text_tokens"`
			Audio int `json:"audio_tokens"`
		} `json:"cached_tokens_details"`
	} `json:"input_token_details"`
	OutputDetails struct {
		Text  int `json:"text_tokens"`
		Audio int `json:"audio_tokens"`
	} `json:"output_token_details"`
}

// cost is in US dollars. A token that the details do not name counts at the price of audio.
func (p price) cost(u usage) float64 {
	in, out := u.InputDetails, u.OutputDetails
	restIn := max(u.Input-in.Text-in.Audio, 0)
	restOut := max(u.Output-out.Text-out.Audio, 0)
	return (float64(in.Text-in.Cached.Text)*p.textIn + float64(in.Cached.Text)*p.textCached +
		float64(in.Audio-in.Cached.Audio+restIn)*p.audioIn + float64(in.Cached.Audio)*p.audioCached +
		float64(out.Text)*p.textOut + float64(out.Audio+restOut)*p.audioOut) / 1e6
}

func TestLedger_ARunThatCouldPassTheBudgetDoesNotBegin(t *testing.T) {
	t.Parallel()
	path := filepath.Join(t.TempDir(), "ledger.jsonl")
	ended := 0.2
	require.NoError(t, reserve(path, entry{Run: "a", Most: 0.6}))
	require.NoError(t, appendEntry(path, entry{Run: "a", Most: 0.6, Spent: &ended}))
	require.NoError(t, reserve(path, entry{Run: "without end", Most: 0.7}))

	assert.ErrorIs(t, reserve(path, entry{Run: "b", Most: 0.7}), errOverBudget)
	assert.NoError(t, reserve(path, entry{Run: "c", Most: 0.5}))

	total, err := spent(path)
	require.NoError(t, err)
	assert.InDelta(t, 0.2+0.7+0.5, total, 1e-9)
	info, err := os.Stat(path)
	require.NoError(t, err)
	assert.Equal(t, fs.FileMode(0o600), info.Mode().Perm())
}

func TestPrice_CachedTokensCostLessAndUnnamedOnesAsAudio(t *testing.T) {
	t.Parallel()
	var u usage
	require.NoError(t, json.Unmarshal([]byte(`{"input_tokens": 3000000, "output_tokens": 2000000,
		"input_token_details": {"text_tokens": 1000000, "audio_tokens": 1000000, "cached_tokens_details": {"text_tokens": 1000000}},
		"output_token_details": {"audio_tokens": 1000000}}`), &u))

	assert.InDelta(t, 0.40+32+32+64+64, prices["gpt-realtime-2.1"].cost(u), 1e-9)
}
