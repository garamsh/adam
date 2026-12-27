package brain_test

import (
	"encoding/json"
	"fmt"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/brain"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

const (
	instruction = "When you are done, say the word PINEAPPLE."
	window      = 20_000
)

func smallWindow() *pluginv1.BrainSettings {
	s := settings()
	s.Models[0].WindowTokens, s.Models[0].MaxAnswerTokens = window, 2_000
	return s
}

// worker is a fake model of a long task. It asks for one large output after another until it has
// made steps calls, and writes a summary when it is asked for one. It counts what a provider would
// count.
type worker struct {
	steps   int
	printed int
	// noSummary makes every summary call fail.
	noSummary bool

	made      int
	summaries int
	largest   int
	requests  []string
	// answers are given again to a request that is made again, as after a kill.
	answers map[string]brain.Answer
}

func (m *worker) script() reply {
	return func(request brain.Request) (brain.Answer, error) {
		encoded, err := json.Marshal(request.Turns)
		if err != nil {
			return brain.Answer{}, err
		}
		tokens := (len(encoded) + len(request.System)) / 4
		m.largest = max(m.largest, tokens)
		m.requests = append(m.requests, string(encoded))
		if answer, ok := m.answers[string(encoded)]; ok {
			return answer, nil
		}
		if m.answers == nil {
			m.answers = map[string]brain.Answer{}
		}
		var answer brain.Answer
		switch {
		case strings.Contains(string(encoded), "is about to be replaced by a summary"):
			m.summaries++
			if m.noSummary {
				return brain.Answer{}, &brain.Failure{Kind: brain.FailureRejected, Reason: "status 400"}
			}
			answer, err = text(fmt.Sprintf("summary %d", m.summaries))(request)
		case m.made < m.steps:
			m.made++
			answer, err = calls(run(fmt.Sprintf("print %d #%d", m.printed, m.made)))(request)
		default:
			answer, err = text("PINEAPPLE")(request)
		}
		answer.Usage.Input = uint64(tokens)
		m.answers[string(encoded)] = answer
		return answer, err
	}
}

// each is a model that answers every request with the same reply.
type each struct{ reply reply }

func (e each) provider() *model {
	script := make([]reply, 200)
	for i := range script {
		script[i] = e.reply
	}
	return newModel(script...)
}

func TestServiceRunKeepsAnInstructionThroughALongTask(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		noSummary bool
		want      string
	}{
		"with summaries":              {want: "Summary of the conversation before this point"},
		"when the summary calls fail": {noSummary: true, want: "[dropped to make room]"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			// About 4,000 tokens a step: fifteen steps are more than three windows.
			work := &worker{steps: 15, printed: 16_000, noSummary: test.noSummary}
			w.say("Count the files. " + instruction)
			w.run(each{work.script()}.provider(), smallWindow(), w.saidTimes(1))

			assert.Equal(t, []string{"PINEAPPLE"}, w.texts())
			assert.Len(t, w.ran, 15)
			assert.Less(t, work.largest, window-2_000, "a request did not fit the window")
			last := work.requests[len(work.requests)-1]
			assert.Contains(t, last, instruction, "the instruction of the first input was lost")
			assert.Contains(t, last, test.want)
			require.NotZero(t, work.summaries)
		})
	}
}

func TestServiceRunTakesAnOutputLargerThanTheWindow(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	work := &worker{steps: 1, printed: 200_000}
	w.say("print much")
	w.run(each{work.script()}.provider(), smallWindow(), w.saidTimes(1))

	assert.Less(t, work.largest, window-2_000)
	assert.Contains(t, work.requests[len(work.requests)-1], "All of it is in /out/1")
}

func TestServiceRunResumesAfterAKillDuringASummary(t *testing.T) {
	t.Parallel()
	play := func(killAt int, after bool) (*world, *worker) {
		w := newWorld(t)
		w.killAt, w.killAfter = killAt, after
		work := &worker{steps: 6, printed: 16_000}
		w.say("Count the files. " + instruction)
		w.run(each{work.script()}.provider(), smallWindow(), w.saidTimes(1))
		return w, work
	}
	whole, work := play(0, false)
	require.NotZero(t, work.summaries)
	for at := 1; at <= whole.writes; at++ {
		for _, after := range []bool{false, true} {
			t.Run(fmt.Sprintf("write %d after %t", at, after), func(t *testing.T) {
				w, got := play(at, after)

				assert.Equal(t, []string{"PINEAPPLE"}, w.texts())
				assert.Equal(t, whole.ran, w.ran)
				assert.Contains(t, got.requests[len(got.requests)-1], instruction)
			})
		}
	}
}

// The kill during the summary call itself, before anything of it is written.
func TestServiceRunResumesAfterAKillWhileTheSummaryIsAsked(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	work := &worker{steps: 6, printed: 16_000}
	inner, killed := work.script(), false
	w.say("Count the files. " + instruction)
	w.run(each{func(request brain.Request) (brain.Answer, error) {
		answer, err := inner(request)
		if work.summaries == 1 && !killed {
			killed = true
			w.do(w.kill)
		}
		return answer, err
	}}.provider(), smallWindow(), w.saidTimes(1))

	assert.True(t, killed)
	assert.Equal(t, []string{"PINEAPPLE"}, w.texts())
	assert.Len(t, w.ran, 6)
}
