package brain_test

import (
	"fmt"
	"maps"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/brain"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// scenario is a fixed script: what the model answers, what the host and the devices do, and how
// many texts end it.
type scenario struct {
	script   []reply
	settings func() *pluginv1.BrainSettings
	arrange  func(w *world)
	says     int
	// ran are the commands that run, each once.
	ran []string
}

var threeCalls = calls(run("forever #a"), run("echo b"), run("echo c"))

func goOnAfterTheReport(w *world) {
	w.onStored = append(w.onStored, hook{match: holds(`"text_ends"`), run: func() { w.say("go on") }})
}

var scenarios = map[string]scenario{
	"calls, a file and a command left running": {
		script: []reply{
			calls(run("echo a"), use{"write", `{"path":"/work/f","content":"one\n"}`}),
			calls(use{"edit", `{"path":"/work/f","old":"one","new":"two"}`}, use{"run", `{"command":"sleep 30","wait_seconds":0}`}),
			text("started"),
			text("it ended"),
		},
		says: 2,
		ran:  []string{"echo a", "sleep 30"},
	},
	"the first of three calls is uncertain": {
		script: []reply{calls(run("uncertain"), run("echo b"), run("echo c")), text("done")},
		says:   1,
		ran:    []string{"uncertain"},
	},
	"cancel during the first of three calls, then a new input": {
		script: []reply{threeCalls, calls(run("echo d")), text("done")},
		arrange: func(w *world) {
			w.onSend["forever #a"] = w.cancel
			goOnAfterTheReport(w)
		},
		says: 2,
		ran:  []string{"forever #a", "echo d"},
	},
	"halt during the first of three calls, resume and a new input": {
		script: []reply{threeCalls, calls(run("echo d")), text("done")},
		arrange: func(w *world) {
			w.onSend["forever #a"] = w.halt
			w.onStored = append(w.onStored, hook{match: holds(`"stop":{`), run: func() {
				w.resume()
				w.say("go on")
			}})
		},
		says: 2,
		ran:  []string{"forever #a", "echo d"},
	},
	"a limit after three calls, then a new input": {
		script: []reply{calls(run("echo a"), run("echo b"), run("echo c")), calls(run("echo d")), text("done")},
		settings: func() *pluginv1.BrainSettings {
			s := settings()
			s.Limits.MaxSteps = 1
			return s
		},
		arrange: goOnAfterTheReport,
		says:    2,
		ran:     []string{"echo a", "echo b", "echo c", "echo d"},
	},
	"an answer with calls that is cut off": {
		script: []reply{cutOff(calls(run("echo never"))), text("in smaller parts")},
		says:   1,
	},
	"an answer without a call that is cut off": {
		script: []reply{cutOff(text("never said")), text("in smaller parts")},
		says:   1,
	},
	"a refusal": {
		script: []reply{refused(calls(run("echo never"))), text("something else")},
		arrange: func(w *world) {
			goOnAfterTheReport(w)
		},
		says: 2,
	},
}

type outcome struct {
	files    map[string]string
	texts    []string
	ran      []string
	requests []string
	writes   int
}

func play(t *testing.T, s scenario, killAt int, after bool) outcome {
	t.Helper()
	w := newWorld(t)
	w.killAt, w.killAfter = killAt, after
	if s.arrange != nil {
		s.arrange(w)
	}
	spec := settings
	if s.settings != nil {
		spec = s.settings
	}
	m := newModel(s.script...)
	w.say("do the work")
	w.run(m, spec(), func() bool { return len(w.said) >= s.says && len(w.inputs) == 0 })
	keys := map[string]bool{}
	for _, said := range w.said {
		require.False(t, keys[said.key], "a say was sent twice: %s", said.text)
		keys[said.key] = true
	}
	return outcome{files: maps.Clone(w.files), texts: w.texts(), ran: w.ran, requests: m.distinct(), writes: w.writes}
}

// A brain is stopped before and after each single write of each script. Every run has to end as the
// run without a stop does.
func TestServiceRunResumesAfterAKillAtEveryWrite(t *testing.T) {
	t.Parallel()
	for name, s := range scenarios {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			whole := play(t, s, 0, false)
			require.Len(t, whole.texts, s.says)
			require.Equal(t, s.ran, whole.ran)
			for at := 1; at <= whole.writes; at++ {
				for _, after := range []bool{false, true} {
					t.Run(fmt.Sprintf("write %d after %t", at, after), func(t *testing.T) {
						got := play(t, s, at, after)

						assert.Equal(t, whole.files, got.files)
						assert.Equal(t, whole.texts, got.texts)
						assert.Equal(t, whole.ran, got.ran)
						assert.ElementsMatch(t, whole.requests, got.requests)
					})
				}
			}
		})
	}
}

func TestServiceRunAfterAKillOfTheCoreBeforeACommandLeftIt(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.loses["sleep 10"] = true
	w.onStored = []hook{{match: holds(`"running":{`), run: func() { w.kill() }}}
	m := newModel(calls(use{"run", `{"command":"sleep 10","wait_seconds":0}`}), text("noted"), text("noted again"))
	w.say("start it")
	w.run(m, settings(), w.saidTimes(1))

	assert.Empty(t, w.ran, "the brain sent the command itself")
	assert.True(t, requestsHold(m, "was not started after all"))
}

func TestServiceRunStopsAtADamagedLog(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.records, w.nextRecord = [][]byte{[]byte("not a record"), []byte(`{}`)}, 3
	err := runOnce(t, w, newModel())

	assert.ErrorIs(t, err, brain.ErrDamagedLog)
}

func TestServiceRunDropsALastRecordThatIsCutOff(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.records, w.nextRecord = [][]byte{[]byte(`{}`), []byte(`{"no`)}, 3
	w.say("hello")
	w.run(newModel(text("hello to you")), settings(), w.saidTimes(1))

	assert.Equal(t, []string{"hello to you"}, w.texts())
}

// The core forgets an input with the record that holds it. From then on only the brain's report
// says that the body is not idle.
func TestServiceRunReportsWorkingBeforeItWritesAnInputDown(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	var reported []string
	// Each input gets a hook of its own: the second one finds an idle brain after a task.
	look := hook{
		match: func(_ []byte, inputs []uint64) bool { return len(inputs) > 0 },
		run: func() {
			reported = append(reported, w.reports[len(w.reports)-1].GetActivity().String())
		},
	}
	w.onStored = append(w.onStored, look)
	w.say("hello")
	w.run(newModel(text("hello to you")), settings(), w.saidTimes(1))
	w.do(func() {
		w.onStored = append(w.onStored, look)
		w.say("again")
	})
	w.run(newModel(text("once more")), settings(), w.saidTimes(2))

	assert.Equal(t, []string{"BRAIN_ACTIVITY_WORKING", "BRAIN_ACTIVITY_WORKING"}, reported)
}

func TestServiceRunStopsAfterFiveDeathsAtOneRecord(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	m := newModel(text("never"))
	w.records, w.nextRecord = [][]byte{[]byte(`{"notes":[{"text":"work","input":1}]}`)}, 2
	for range 5 {
		w.records, w.nextRecord = append(w.records, []byte(`{"start":true}`)), w.nextRecord+1
	}
	w.run(m, settings(), func() bool { return len(w.reports) > 0 })

	assert.Equal(t, "BRAIN_ACTIVITY_STUCK", w.reports[len(w.reports)-1].GetActivity().String())
	assert.Empty(t, m.requests)
}

// The core sends an input again until a record holds it, so a halt may arrive after its end.
func TestServiceRunIsNotHeldByAHaltThatIsOverAtTheStart(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.say("start")
	w.halt()
	w.resume()
	w.say("go on")
	w.run(newModel(text("going on")), settings(), w.saidTimes(1))

	assert.Equal(t, []string{"going on"}, w.texts())
}

func TestServiceRunWritesAgainWhatAFullDiskRefused(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.refusals = 3
	w.say("start")
	w.run(newModel(calls(run("echo once")), text("done")), settings(), w.saidTimes(1))

	assert.Equal(t, []string{"done"}, w.texts())
	assert.Equal(t, []string{"echo once"}, w.ran)
	assert.Contains(t, activities(w), corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_DISK)
	require.Len(t, w.refusedAt, 3)
	assert.GreaterOrEqual(t, w.refusedAt[1]-w.refusedAt[0], (500 * time.Millisecond).Nanoseconds())
	assert.GreaterOrEqual(t, w.refusedAt[2]-w.refusedAt[1], time.Second.Nanoseconds())
	assert.Less(t, w.refusedAt[2]-w.refusedAt[0], (3 * time.Second).Nanoseconds())
}
