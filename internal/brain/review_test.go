package brain_test

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/brain"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// encoded are the requests that a model saw, as one text.
func encoded(t *testing.T, m *model) string {
	t.Helper()
	m.mu.Lock()
	defer m.mu.Unlock()
	data, err := json.Marshal(m.requests)
	require.NoError(t, err)
	return string(data)
}

// cancelled says that the command of this script was ended by a cancel.
func (w *world) cancelledEnd(script string) bool {
	for _, action := range w.actions {
		if action.script == script {
			return action.end.GetOutcome() == corev1.Outcome_OUTCOME_CANCELLED
		}
	}
	return false
}

func TestServiceRunDoesNotForgetWhatItSentToADeviceThatIsAwayAfterAKill(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		call   use
		action string
		device uint64
		result string
	}{
		"a command": {run("echo sent"), "echo sent", 1, "exit status 0"},
		"a write":   {use{"write", `{"path":"/work/f","content":"one\n"}`}, "write /work/f", 2, "created /work/f"},
		"a read":    {use{"read", `{"path":"/work/g"}`}, "read /work/g", 2, "what is in it"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			w.files["/work/g"] = "what is in it"
			w.onSend[test.action] = func() {
				w.takeAway(test.device)
				w.kill()
			}
			m := newModel(calls(test.call), text("done"))
			w.say("do it")

			w.run(m, settings(), w.saidTimes(1))

			assert.Contains(t, encoded(t, m), test.result)
			assert.NotContains(t, encoded(t, m), "is away")
		})
	}
}

// awayCalls are calls to a device, each with the number of the device and what its answer holds.
var awayCalls = map[string]struct {
	call   use
	device uint64
	kind   string
	result string
}{
	"a command": {run("echo late"), 1, "command", "exit status 0"},
	"a write":   {use{"write", `{"path":"/work/f","content":"one\n"}`}, 2, "files", "created /work/f"},
	"a read":    {use{"read", `{"path":"/work/g"}`}, 2, "files", "what is in it"},
}

func TestServiceRunWaitsForADeviceThatComesBack(t *testing.T) {
	t.Parallel()
	for name, test := range awayCalls {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			w.files["/work/g"] = "what is in it"
			all := w.devices
			w.takeAway(test.device)
			w.timers = append(w.timers, timer{at: w.now + (40 * time.Second).Nanoseconds(), fire: func() {
				w.devices = all
				w.takeAway(0)
			}})
			m := newModel(calls(test.call), text("done"))
			w.say("do it")

			w.run(m, settings(), w.saidTimes(1))

			assert.Contains(t, encoded(t, m), test.result)
			assert.NotContains(t, encoded(t, m), "is away")
		})
	}
}

func TestServiceRunTellsOfADeviceThatStaysAway(t *testing.T) {
	t.Parallel()
	for name, test := range awayCalls {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			w.takeAway(test.device)
			from := w.now
			m := newModel(calls(test.call), text("done"))
			w.say("do it")

			w.run(m, settings(), w.saidTimes(1))

			assert.Contains(t, encoded(t, m), "the "+test.kind+" device is away")
			assert.Less(t, w.now-from, (2 * time.Minute).Nanoseconds())
		})
	}
}

func TestServiceRunStopsWhileItWaitsForADevice(t *testing.T) {
	t.Parallel()
	for name, test := range awayCalls {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			w.takeAway(test.device)
			w.timers = append(w.timers, timer{at: w.now + (5 * time.Second).Nanoseconds(), fire: w.cancel})
			m := newModel(calls(test.call), text("never"))
			w.say("do it")

			w.run(m, settings(), w.saidTimes(1))

			assert.NotContains(t, w.texts(), "never")
			assert.Empty(t, w.ran)
			assert.Less(t, w.now, (30 * time.Second).Nanoseconds())
		})
	}
}

func TestServiceRunEndsAWaitAndAStopForACommandThatTheCoreDoesNotHave(t *testing.T) {
	t.Parallel()
	for name, call := range map[string]reply{
		"wait without a time": func(r brain.Request) (brain.Answer, error) {
			answer, err := handleCalls("wait")(r)
			if err == nil {
				answer.Calls[0].Input = json.RawMessage(strings.Replace(string(answer.Calls[0].Input), "}", `,"wait_seconds":0}`, 1))
			}
			return answer, err
		},
		"wait": handleCalls("wait"),
		"stop": handleCalls("stop"),
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			w.onStored = []hook{{match: holds(`"running":{`), run: func() { clear(w.actions) }}}
			m := newModel(calls(use{"run", `{"command":"forever","wait_seconds":0}`}), call, text("done"))
			w.say("start it")

			w.run(m, settings(), w.saidTimes(1))

			assert.Equal(t, []string{"done"}, w.texts())
			assert.Contains(t, encoded(t, m), "was not started after all")
		})
	}
}

func TestServiceRunCancelsTheCommandThatACallWaitsFor(t *testing.T) {
	t.Parallel()
	for name, call := range map[string]string{"wait": "wait", "stop": "stop"} {
		for _, killed := range []bool{false, true} {
			t.Run(name+map[bool]string{true: ", with a kill"}[killed], func(t *testing.T) {
				t.Parallel()
				w := newWorld(t)
				w.onStored = []hook{{match: holds(`"waits":`), run: func() {
					w.cancel()
					if killed {
						w.kill()
					}
				}}}
				m := newModel(calls(use{"run", `{"command":"forever","wait_seconds":0}`}), handleCalls(call), text("never"))
				w.say("start it")

				w.run(m, settings(), w.saidTimes(1))

				assert.True(t, w.cancelledEnd("forever"), "the command goes on")
				assert.NotContains(t, w.texts()[0], "Still running")
				assert.NotContains(t, w.texts()[0], "Not run")
			})
		}
	}
}

func TestServiceRunWaitsForTheResumeBeforeItLooksAWriteUp(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.onStored = []hook{{match: holds(`"write":{`), run: w.halt}}
	m := newModel(calls(use{"write", `{"path":"/work/f","content":"one\n"}`}), text("never"))
	w.say("write it")
	resumed := false

	w.run(m, settings(), func() bool {
		if !resumed {
			resumed = true
			w.resume()
			return false
		}
		return len(w.said) > 0
	})

	assert.Contains(t, w.texts()[0], "Not run: write")
	assert.NotContains(t, w.files, "/work/f")
}

func TestServiceRunAsksNothingWhileTheBodyIsHalted(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.halted = true
	m := newModel(text("done"))
	w.say("work")
	asked := -1

	w.run(m, settings(), func() bool {
		if asked < 0 {
			asked = len(m.requests)
			w.resume()
			return false
		}
		return len(w.said) > 0
	})

	assert.Zero(t, asked)
	assert.Equal(t, []string{"done"}, w.texts())
}

func TestServiceRunSendsNothingAfterTheCoreRefusesForAHalt(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	// The core knows of the halt before the brain is told.
	w.onStored = []hook{{match: holds(`"answer":{`), run: func() { w.halted = true }}}
	m := newModel(calls(run("echo once")), text("done"))
	w.say("work")
	sends := -1

	w.run(m, settings(), func() bool {
		if sends < 0 {
			sends = len(w.sends)
			w.resume()
			return false
		}
		return len(w.said) > 0
	})

	assert.Equal(t, 1, sends)
	assert.Equal(t, []string{"echo once"}, w.ran)
}

func TestServiceRunDoesNotSendATextFromBeforeAStopAfterAKill(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.onStored = []hook{{match: holds(`"text":{`), run: func() {
		w.cancel()
		w.kill()
	}}}
	w.say("work")

	w.run(newModel(text("from before the stop")), settings(), func() bool { return len(w.inputs) == 0 })

	// The task was over with the answer, so the stop owes no report: nothing at all is said.
	assert.Empty(t, w.said)
}

func TestServiceRunCancelsAfterAKillWhatRunsBehindAStop(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		call   use
		action string
	}{
		"a command": {run("forever"), "forever"},
		"a write":   {use{"write", `{"path":"/work/f","content":"one\n"}`}, "write /work/f"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			w.hangs[test.action] = true
			w.onSend[test.action] = func() {
				w.cancel()
				w.kill()
			}
			w.say("work")

			w.run(newModel(calls(test.call)), settings(), w.saidTimes(1))

			assert.True(t, w.cancelledEnd(test.action))
		})
	}
}

// late tells the brain what became of an action that ended uncertain.
func (w *world) late(answer *pluginv1.LateAnswer) {
	w.input(&pluginv1.Input{What: &pluginv1.Input_LateAnswer{LateAnswer: answer}})
}

func TestServiceRunTellsTheModelWhatBecameOfAnUncertainAction(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		answer    func(key string) *pluginv1.LateAnswer
		told      string
		afterStop bool
		cancels   bool
	}{
		"ended": {
			answer: func(key string) *pluginv1.LateAnswer {
				return &pluginv1.LateAnswer{RepeatKey: key, Answer: &pluginv1.LateAnswer_Ended{Ended: &corev1.End{Outcome: corev1.Outcome_OUTCOME_FAILED, Message: "it broke"}}}
			},
			told: "it is now known: the action ended failed: it broke",
		},
		"never started": {
			answer: func(key string) *pluginv1.LateAnswer {
				return &pluginv1.LateAnswer{RepeatKey: key, Answer: &pluginv1.LateAnswer_NotStarted{NotStarted: &pluginv1.NotStarted{}}}
			},
			told: "never started and never will",
		},
		"running": {
			answer: running,
			told:   "that was uncertain is running",
		},
		"running, from before a stop and a new input": {
			answer:    running,
			told:      "that was uncertain is running",
			afterStop: true,
			cancels:   true,
		},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			m := newModel(calls(run("uncertain")), text("noted"), text("noted again"), text("and again"))
			w.say("work")
			if test.afterStop {
				w.onSend["uncertain"] = w.cancel
				goOnAfterTheReport(w)
			}
			step := 0

			w.run(m, settings(), func() bool {
				said := 1
				if test.afterStop {
					said = 2
				}
				if step == 0 && len(w.said) == said {
					step++
					w.late(test.answer(w.sends[0]))
					w.say("well?")
					return false
				}
				return len(w.said) > said
			})

			assert.Contains(t, encoded(t, m), test.told)
			assert.Equal(t, test.cancels, len(w.cancels) > 0, "cancels: %v", w.cancels)
		})
	}
}

func running(key string) *pluginv1.LateAnswer {
	return &pluginv1.LateAnswer{RepeatKey: key, Answer: &pluginv1.LateAnswer_Running{Running: &pluginv1.Running{}}}
}

func TestServiceRunStopsACommandThatRanItsTimeWhileTheModelIsAwaited(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	spec := settings()
	spec.Limits.MaxCommandMs = 1000
	later := func(brain.Request) (brain.Answer, error) {
		return brain.Answer{}, &brain.Failure{Kind: brain.FailureRetry, RetryAfter: time.Hour, Reason: "status 529"}
	}
	m := newModel(calls(use{"run", `{"command":"forever","wait_seconds":0}`}), later, text("done"))
	w.say("start it")
	start := w.now

	w.run(m, spec, func() bool { return w.cancelledEnd("forever") })

	assert.Less(t, w.now-start, time.Hour.Nanoseconds())
}

func TestServiceRunStopsACommandThatRanItsTimeWhileACallIsSilent(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	spec := settings()
	spec.Limits.MaxCommandMs = 1000
	a := newAPI(t, w, asks("tool_use", "run", `{"command":"forever","wait_seconds":0}`), silentStream())
	w.say("start it")
	start := w.now

	w.run(a.provider(), spec, func() bool { return w.cancelledEnd("forever") })

	assert.Less(t, w.now-start, time.Minute.Nanoseconds())
}

// A halt ends the command by itself, so its end is there before the stop is written down.
func TestServiceRunGivesTheWaitingCallTheEndOfACommandThatAHaltEnded(t *testing.T) {
	t.Parallel()
	for name, killed := range map[string]bool{"without a kill": false, "with a kill after the stop": true} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			w.onStored = []hook{{match: holds(`"waits":`), run: w.halt}}
			if killed {
				w.onStored = append(w.onStored, hook{match: holds(`"stop":{`), run: w.kill})
			}
			m := newModel(calls(use{"run", `{"command":"forever","wait_seconds":0}`}), handleCalls("wait"), text("never"))
			w.say("start it")
			resumed := false

			w.run(m, settings(), func() bool {
				if !resumed {
					resumed = true
					w.resume()
					return false
				}
				return len(w.said) > 0
			})

			assert.NotContains(t, w.texts()[0], "Not run")
		})
	}
}

func TestServiceRunEndsTheRetriesAtTheLimitOfTime(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	spec := settings()
	spec.Limits.MaxTimeMs = 1000
	a := newAPI(t, w, status(500, "api_error"))
	w.say("work")
	start := w.now

	w.run(a.provider(), spec, w.saidTimes(1))

	assert.Contains(t, w.texts()[0], "the limit of time was reached")
	// The second wait would be a second long, and the task has half of it left.
	assert.LessOrEqual(t, w.now-start, (1100 * time.Millisecond).Nanoseconds())
	assert.Len(t, a.at, 2)
}

func TestServiceRunEndsASilentCallAtTheLimitOfTime(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	spec := settings()
	spec.Limits.MaxTimeMs = 1000
	a := newAPI(t, w, silentStream())
	w.say("work")
	start := w.now

	w.run(a.provider(), spec, w.saidTimes(1))

	assert.Contains(t, w.texts()[0], "the limit of time was reached")
	assert.LessOrEqual(t, w.now-start, (2 * time.Second).Nanoseconds())
}

func TestServiceRunCountsTheCostOfCallsWithoutAnAnswer(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	spec := settings()
	// Ten millionths of a dollar for the ten tokens that the fake API counts for a request.
	spec.Models[0].Price = &pluginv1.ModelPrice{Input: 1_000_000, Output: 1}
	spec.Limits.MaxCostMicrousd = 25
	a := newAPI(t, w, brokenStream())
	w.say("work")

	w.run(a.provider(), spec, w.saidTimes(1))

	assert.Contains(t, w.texts()[0], "the limit of cost was reached")
	assert.Len(t, a.at, 3)
	require.Len(t, w.uses, 3)
	assert.Equal(t, uint64(10), w.uses[2].GetInputTokens())
}

func TestServiceRunGivesUpAnAnswerThatItCannotTakeThreeTimes(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	a := newAPI(t, w, stream(events("a_new_reason", textBlock("what?")...)))
	w.say("work")

	w.run(a.provider(), settings(), w.saidTimes(1))

	assert.Contains(t, w.texts()[0], "a reason that is not known")
	assert.Len(t, a.at, 3)
	assert.Len(t, w.uses, 3)
}

func TestServiceRunReportsTheUseOfEveryCallAlsoOfSummaries(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	work := &worker{steps: 12, printed: 8_000}
	m := each{work.script()}.provider()
	w.say(instruction)

	w.run(m, smallWindow(), w.saidTimes(1))

	require.Positive(t, work.summaries)
	assert.Len(t, w.uses, len(m.requests))
}

func TestServiceRunAsksAgainAfterAnEmptyAnswer(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	m := newModel(text(""), text("done"))
	w.say("work")

	w.run(m, settings(), w.saidTimes(1))

	assert.Equal(t, []string{"done"}, w.texts())
	require.Len(t, m.requests, 2)
	for _, turn := range m.requests[1].Turns {
		assert.NotEqual(t, brain.RoleAssistant, turn.Role)
	}
}

func TestServiceRunStopsAfterThreeEmptyAnswers(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.say("work")
	m := newModel(text(""), text(" \n"), text(""), text("never"))

	w.run(m, settings(), w.saidTimes(1))

	assert.Contains(t, w.texts()[0], "the answer was empty three times in a row")
	assert.Len(t, m.requests, 3)
}

func TestServiceRunSummarizesAgainInTheTaskAfterOneThatWasTooLong(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	tooLong := status(413, "request_too_large")
	a := newAPI(t, w, tooLong, says("a summary"), tooLong, tooLong, says("another summary"), says("done"))
	w.say("work")
	goOnAfterTheReport(w)

	w.run(a.provider(), settings(), w.saidTimes(2))

	assert.Contains(t, w.texts()[0], "too long, also after a summary")
	assert.Equal(t, "done", w.texts()[1])
}

func TestServiceRunSaysThatItWorksAgainWhenTheModelAnswersAfterAWait(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	a := newAPI(t, w, append(repeat(status(529, "overloaded_error"), 10), asks("tool_use", "run", `{"command":"echo on"}`), says("done"))...)
	w.say("work")

	w.run(a.provider(), settings(), w.saidTimes(1))

	all := activities(w)
	for i, activity := range all {
		if activity == corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_MODEL {
			require.Greater(t, len(all), i+1)
			assert.Equal(t, corev1.BrainActivity_BRAIN_ACTIVITY_WORKING, all[i+1])
			return
		}
	}
	assert.Fail(t, "the brain never waited for the model", "%v", all)
}

func TestServiceRunDoesNotFollowARedirectWithTheKey(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	var followed atomic.Int32
	other := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { followed.Add(1) }))
	t.Cleanup(other.Close)
	a := newAPI(t, w, func(_ *api, rw http.ResponseWriter, r *http.Request) {
		http.Redirect(rw, r, other.URL, http.StatusTemporaryRedirect)
	})
	w.say("work")

	// A redirect is no answer, so the brain asks again.
	w.run(a.provider(), settings(), func() bool { return len(a.waits()) > 0 })

	assert.Zero(t, followed.Load())
}
