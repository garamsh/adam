package brain

import (
	"context"
	"encoding/json"
	"fmt"
	"maps"
	"slices"
	"strconv"
	"strings"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// askRunning asks, once after a start, about every command that the log calls still running. One
// that was not started after all is told to the model, and is not sent by the brain.
func (s *service) askRunning(ctx context.Context) error {
	if s.askedRunning {
		return nil
	}
	s.askedRunning = true
	for _, key := range slices.Sorted(maps.Keys(s.state.Running)) {
		got, err := s.askKey(ctx, key)
		if err != nil {
			return err
		}
		if !got.notSent {
			continue
		}
		note := noteEntry{Text: fmt.Sprintf("The command %s (%s) that was called still running was not started after all.", key, s.state.Running[key].Script)}
		if err := s.write(ctx, &record{Notes: []noteEntry{note}, Ended: []string{key}}, nil, []string{key}); err != nil {
			return err
		}
	}
	return nil
}

// awaited is the handle that the next call of the newest answer waits for or stops.
func (s *service) awaited() string {
	i := s.state.openCall()
	if i < 0 || (s.state.Answer.Broken && !s.state.Answer.Walled) {
		return ""
	}
	// Behind a wall only a call that was waiting still takes the command's end as its result.
	if s.state.Answer.Walled && !s.state.Answer.Calls[i].Waits {
		return ""
	}
	call := s.state.Answer.Calls[i].Call
	input := handleInput{}
	if (call.Name != toolWait && call.Name != toolStop) || json.Unmarshal(call.Input, &input) != nil {
		return ""
	}
	return input.Handle
}

// takeEnds adds the ends of the commands that were left running to the record.
func (s *service) takeEnds(r *record, settled *[]string) {
	awaited := s.awaited()
	for _, key := range slices.Sorted(maps.Keys(s.state.Running)) {
		end := s.ends[key]
		if end == nil || key == awaited {
			continue
		}
		command := s.state.Running[key]
		text := s.commandEnd(key, end)
		if s.overdue[key] {
			text = s.tooLongRan(text)
		}
		note := noteEntry{Text: fmt.Sprintf("The command %s (%s) has ended.\n%s", key, command.Script, text)}
		if end.GetOutcome() == corev1.Outcome_OUTCOME_UNCERTAIN {
			note.Uncertain = "command " + key
		}
		r.Notes = append(r.Notes, note)
		r.Ended = append(r.Ended, key)
		*settled = append(*settled, key)
	}
}

// stopOverdue cancels the commands that have run for as long as the spec allows.
func (s *service) stopOverdue() error {
	// The timer has fired or is not needed: the next wait makes a new one.
	s.overdueAt = 0
	now := s.clock.NowNs()
	for _, key := range slices.Sorted(maps.Keys(s.state.Running)) {
		if s.state.Running[key].DeadlineNs > now || s.overdue[key] {
			continue
		}
		s.overdue[key] = true
		if err := s.cancel(key); err != nil {
			return err
		}
	}
	return nil
}

// recordOf is the number of the answer's record in an action's key, which ends
// "<record>-<call>-<step>".
func recordOf(key string) uint64 {
	parts := strings.Split(key, "-")
	if len(parts) < 3 {
		return 0
	}
	// A part that may hold more than the number holds the prefix before it.
	record := parts[len(parts)-3]
	digits := len(record)
	for digits > 0 && record[digits-1] >= '0' && record[digits-1] <= '9' {
		digits--
	}
	number, _ := strconv.ParseUint(record[digits:], 10, 64)
	return number
}

// takeLate tells the model what became of an action that ended uncertain.
func (s *service) takeLate(late *pluginv1.LateAnswer, r *record) {
	key := late.GetRepeatKey()
	text := ""
	switch answer := late.GetAnswer().(type) {
	case *pluginv1.LateAnswer_Ended:
		text = fmt.Sprintf("Of the action %s that was uncertain it is now known: %s", key, s.commandEnd(key, answer.Ended))
	case *pluginv1.LateAnswer_Running:
		text = fmt.Sprintf("The action %s that was uncertain is running.", key)
		// One from before a stop is not to run, whatever came after the stop.
		if recordOf(key) < s.state.Wall {
			_ = s.cancel(key)
		}
	case *pluginv1.LateAnswer_NotStarted:
		text = fmt.Sprintf("The action %s that was uncertain never started and never will.", key)
	}
	r.Notes = append(r.Notes, noteEntry{Text: text})
}
