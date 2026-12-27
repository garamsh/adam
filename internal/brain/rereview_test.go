package brain_test

import (
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/brain"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

func TestServiceRunTakesTheCoreAtItsWordThatARunningCommandWasNotStarted(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.onStored = []hook{{match: holds(`"running":{`), run: func() {
		clear(w.actions)
		state := &pluginv1.ActionState{RepeatKey: w.sends[0], State: &pluginv1.ActionState_NotStarted{NotStarted: &pluginv1.NotStarted{}}}
		w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionState{ActionState: state}})
	}}}
	m := newModel(calls(use{"run", `{"command":"forever","wait_seconds":0}`}), text("done"), text("noted"))
	w.say("start it")

	w.run(m, settings(), w.saidTimes(1))

	assert.Contains(t, encoded(t, m), "was not started after all")
}

// A text is from after a stop by the number of its record, as an action is.
func TestServiceRunCancelsOnlyWhatWasSentBeforeAStopWhenItTurnsOutToRun(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	m := newModel(text("first"), text("second"), text("noted"))
	w.say("work")
	step := 0
	var before, after string

	w.run(m, settings(), func() bool {
		switch {
		case step == 0 && len(w.said) == 1:
			step, before = 1, w.sends[0]
			w.cancel()
			w.say("go on")
		case step == 1 && len(w.said) == 2:
			step, after = 2, w.sends[1]
			w.late(running(after))
			w.late(running(before))
		}
		return step == 2 && len(w.cancels) > 0
	})

	assert.NotEqual(t, before, after)
	assert.Equal(t, []string{before}, w.cancels)
}

func TestNewServiceRefusesAModelWithoutAPriceUnderALimitOfCost(t *testing.T) {
	t.Parallel()
	tests := map[string]struct {
		price   *pluginv1.ModelPrice
		limit   uint64
		refused bool
	}{
		"no price":               {limit: 1, refused: true},
		"no price of the answer": {price: &pluginv1.ModelPrice{Input: 1}, limit: 1, refused: true},
		"no price of the input":  {price: &pluginv1.ModelPrice{Output: 1}, limit: 1, refused: true},
		"a price":                {price: &pluginv1.ModelPrice{Input: 1, Output: 1}, limit: 1},
		"no limit and no price":  {},
	}
	for name, test := range tests {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			spec := settings()
			spec.Models[0].Price = test.price
			spec.Limits.MaxCostMicrousd = test.limit

			err := newService(newWorld(t), newModel(), spec)

			if test.refused {
				require.ErrorIs(t, err, brain.ErrModelNotPriced)
				return
			}
			require.NoError(t, err)
		})
	}
}
