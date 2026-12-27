package brain

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

const (
	notRunStopped = "not run: the task was stopped."
	notRunBroken  = "not run: an earlier call of this answer did not end done."
)

// callResult is what a call came to, and what goes into the same record.
type callResult struct {
	entry   resultEntry
	settled []string
	running map[string]runningCommand
	ended   []string
	// again says that there is no result yet: a stop came, or a record was written for a next step.
	again bool
}

func notRun(text string) callResult {
	return callResult{entry: resultEntry{Text: text, IsError: true, Breaks: true}}
}

func failed(format string, args ...any) callResult {
	return callResult{entry: resultEntry{Text: fmt.Sprintf(format, args...), IsError: true, Breaks: true}}
}

func badCall(format string, args ...any) callResult {
	result := failed(format, args...)
	result.entry.BadCall = true
	return result
}

// doCalls brings the next call of the newest answer, or the next reads side by side, to a result.
func (s *service) doCalls(ctx context.Context) error {
	answer := s.state.Answer
	first := s.state.openCall()
	if answer.Broken && !answer.Walled {
		r := &record{}
		for i := first; i < len(answer.Calls); i++ {
			if !answer.Calls[i].Done {
				r.Results = append(r.Results, resultEntry{Call: i, Text: notRunBroken, IsError: true})
			}
		}
		return s.write(ctx, r, nil, nil)
	}
	last := first + 1
	if s.onlyReads(answer.Calls[first].Call.Name) && !answer.Walled {
		for last < len(answer.Calls) && s.onlyReads(answer.Calls[last].Call.Name) && !answer.Calls[last].Done {
			last++
		}
		// Each is begun before any is waited for.
		for i := first + 1; i < last; i++ {
			if err := s.beginRead(ctx, i); err != nil {
				return err
			}
		}
	}
	s.attempted = max(s.attempted, last)
	r := &record{}
	var settled []string
	for i := first; i < last; i++ {
		result, err := s.doCall(ctx, i)
		if err != nil {
			return err
		}
		if result.again {
			break
		}
		result.entry.Call = i
		r.Results = append(r.Results, result.entry)
		settled = append(settled, result.settled...)
		for key, command := range result.running {
			if r.Running == nil {
				r.Running = map[string]runningCommand{}
			}
			r.Running[key] = command
		}
		r.Ended = append(r.Ended, result.ended...)
	}
	if len(r.Results) == 0 {
		return nil
	}
	return s.write(ctx, r, nil, settled)
}

func (s *service) doCall(ctx context.Context, i int) (callResult, error) {
	call := s.state.Answer.Calls[i].Call
	switch call.Name {
	case toolRun:
		return s.doRun(ctx, i)
	case toolWait:
		return s.doWait(ctx, i)
	case toolStop:
		return s.doStop(ctx, i)
	case toolRead:
		return s.doRead(ctx, i)
	case toolEdit:
		return s.doEdit(ctx, i)
	case toolWrite:
		return s.doWrite(ctx, i)
	case toolFind:
		return s.doFind(i)
	case toolCall:
		return s.doCallTool(ctx, i)
	}
	return s.doServerTool(ctx, i, call.Name, call.Input)
}

// arguments reads the arguments of a call.
func arguments(input json.RawMessage, into any) error {
	decoder := json.NewDecoder(strings.NewReader(string(input)))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(into); err != nil {
		return fmt.Errorf("the arguments cannot be read: %w", err)
	}
	return nil
}

// endText says how an action ended that did not end done.
func endText(end *corev1.End) string {
	outcome := strings.ToLower(strings.TrimPrefix(end.GetOutcome().String(), "OUTCOME_"))
	if end.GetOutcome() == corev1.Outcome_OUTCOME_UNCERTAIN {
		return "uncertain: this may have run and may still be running. Look before you repeat it. " + end.GetMessage()
	}
	return "the action ended " + outcome + ": " + end.GetMessage()
}
