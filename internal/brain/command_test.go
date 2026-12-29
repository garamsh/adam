package brain_test

import (
	"testing"

	"github.com/stretchr/testify/assert"

	"github.com/garamsh/adam/internal/brain"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

func TestServiceRunCommandThatNeverEnds(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	m := newModel(calls(run("forever")), handleCalls("stop"), text("stopped it"), text("still here"))
	w.say("start the server")
	w.run(m, settings(), w.saidTimes(1))
	w.do(func() { w.say("are you there?") })
	w.run(m, settings(), w.saidTimes(2))

	assert.Equal(t, []string{"stopped it", "still here"}, w.texts())
	assert.True(t, requestsHold(m, "still running. handle: "), "the model was not told that the command goes on")
	assert.True(t, requestsHold(m, "the action ended cancelled"), "stop did not stop the command")
}

func TestServiceRunCommandThatEndsAfterTheTime(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	m := newModel(calls(run("sleep 300")), handleCalls("wait"), handleCalls("wait"), text("done"))
	w.say("build it")
	w.run(m, settings(), w.saidTimes(1))

	assert.True(t, requestsHold(m, "working"), "no output so far was given")
	assert.True(t, requestsHold(m, "slept"), "the end was not given")
}

func TestServiceRunCommandThatEndsAfterTheTask(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	m := newModel(calls(use{"run", `{"command":"sleep 1000","wait_seconds":0}`}), text("started"), text("it has ended"))
	w.say("build it in the background")
	w.run(m, settings(), w.saidTimes(2))

	assert.Equal(t, []string{"started", "it has ended"}, w.texts())
	assert.True(t, requestsHold(m, "has ended.\\nexit status 0"), "the end did not come as a message")
}

func TestServiceRunInputDuringTheWait(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.onSend["forever"] = func() { w.say("how is it going?") }
	m := newModel(calls(run("forever")), handleCalls("stop"), text("stopped"))
	w.say("start it")
	w.run(m, settings(), w.saidTimes(1))

	assert.True(t, requestsHold(m, "still running. handle: "))
	assert.True(t, requestsHold(m, "how is it going?"), "the input did not reach the model")
	assert.Equal(t, int64(1_000_000_000), w.NowNs(), "the input waited for the time of the command")
}

func TestServiceRunWaitsOnForAPersonWhoWritesAgainAndAgain(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	script := []reply{calls(run("sleep 300"))}
	for range 10 {
		script = append(script, func(request brain.Request) (brain.Answer, error) {
			w.do(func() { w.say("and now?") })
			return handleCalls("wait")(request)
		})
	}
	m := newModel(append(script, handleCalls("wait"), handleCalls("wait"), text("done"))...)
	w.say("build it")
	w.run(m, settings(), w.saidTimes(1))

	assert.Equal(t, []string{"done"}, w.texts())
	assert.False(t, requestsHold(m, "several times in a row"), "a wait that an input ended counts as a repeat")
}

func TestServiceRunRestartBetweenTheTimeAndTheEnd(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.onStored = []hook{{match: holds(`"running":{`), run: func() { w.kill() }}}
	m := newModel(calls(run("sleep 300")), handleCalls("wait"), handleCalls("wait"), text("done"))
	w.say("build it")
	w.run(m, settings(), w.saidTimes(1))

	assert.Equal(t, []string{"sleep 300"}, w.ran)
	assert.True(t, requestsHold(m, "slept"))
}

func TestServiceRunStopOfACommandThatHasJustEnded(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	// The command ends just after the model was told that it runs.
	w.onStored = []hook{{match: holds(`"running":{`), run: func() {
		for key := range w.actions {
			w.end(key, done(t, endedZero()))
		}
	}}}
	m := newModel(calls(use{"run", `{"command":"forever","wait_seconds":0}`}), handleCalls("stop"), text("done"), text("noted"))
	w.say("start it and stop it")
	w.run(m, settings(), w.saidTimes(1))

	assert.True(t, requestsHold(m, "exit status 0"), "stop did not give how the command ended")
	assert.False(t, requestsHold(m, "ended cancelled"))
}

func TestServiceRunStopsACommandAtTheLimitOfItsTime(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	m := newModel(calls(use{"run", `{"command":"forever","wait_seconds":0}`}), text("started"), text("it was stopped"))
	limited := settings()
	limited.Limits.MaxCommandMs = 60_000
	w.say("start it")
	w.run(m, limited, w.saidTimes(2))

	assert.True(t, requestsHold(m, "a command may run for 1m0s at most"))
}

func TestNewServiceRefusesAProviderTheSpecDoesNotList(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	m := newModel()
	listed := settings()
	listed.Models = []*pluginv1.Model{{Provider: "someone else", Name: "their-model"}}
	err := newService(w, m, listed)

	assert.ErrorContains(t, err, "the spec does not list the model")
	assert.Empty(t, m.requests)
}
