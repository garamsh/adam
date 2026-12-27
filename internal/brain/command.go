package brain

import (
	"context"
	"fmt"
	"time"

	commandv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1alpha1"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	"google.golang.org/protobuf/proto"
)

type runInput struct {
	Command     string `json:"command"`
	Folder      string `json:"folder,omitempty"`
	WaitSeconds *int   `json:"wait_seconds,omitempty"`
	Device      string `json:"device,omitempty"`
}

type handleInput struct {
	Handle      string `json:"handle"`
	WaitSeconds *int   `json:"wait_seconds,omitempty"`
}

func waitFor(seconds *int) time.Duration {
	if seconds == nil {
		return defaultCommandWait
	}
	return min(max(time.Duration(*seconds)*time.Second, 0), maxCommandWait)
}

func (s *service) maxCommand() time.Duration {
	if ms := s.config.Settings.GetLimits().GetMaxCommandMs(); ms > 0 {
		return time.Duration(ms) * time.Millisecond
	}
	return defaultMaxCommand
}

func (s *service) doRun(ctx context.Context, i int) (callResult, error) {
	answer := s.state.Answer
	input := runInput{}
	if err := arguments(answer.Calls[i].Call.Input, &input); err != nil {
		return badCall("%v", err), nil
	}
	if input.Command == "" {
		return badCall("run needs a command"), nil
	}
	key := s.actionKey(answer.Record, i, 0)
	device, err := s.device("command", input.Device)
	if err != nil && !answer.Walled {
		// The command may have been sent before a restart, to a device that is away now.
		never, asked := s.neverSent(ctx, key)
		if asked != nil || never {
			return failed("%v", err), asked
		}
	}
	a := action{key: key, device: device.GetName(), typ: "start", args: &commandv1.Start{Script: input.Command, Folder: input.Folder}}
	got, err := s.start(ctx, a, answer.Walled)
	if err != nil {
		return callResult{}, err
	}
	switch {
	case got.notSent:
		return s.notSentResult(answer.Walled, key), nil
	case got.end != nil:
		return s.commandResult(key, got.end), nil
	case answer.Walled:
		return s.cancelled(ctx, key)
	}
	wait := waitFor(input.WaitSeconds)
	command := runningCommand{Script: input.Command, Device: device.GetName(), DeadlineNs: answer.AtNs + s.maxCommand().Nanoseconds()}
	if wait == 0 {
		return callResult{
			entry:   resultEntry{Text: "started and left running. handle: " + key},
			running: map[string]runningCommand{key: command},
		}, nil
	}
	return s.waitCommand(ctx, key, command, wait)
}

// waitCommand waits for a command for a time, and no longer than the command may run.
func (s *service) waitCommand(ctx context.Context, key string, command runningCommand, wait time.Duration) (callResult, error) {
	deadline := s.clock.NowNs() + wait.Nanoseconds()
	got, err := s.wait(ctx, key, min(deadline, command.DeadlineNs), true, false)
	if err != nil {
		return callResult{}, err
	}
	switch {
	case got.stopped:
		return callResult{again: true}, nil
	case got.notSent:
		return s.notSentResult(false, key), nil
	case got.end != nil:
		result := s.commandResult(key, got.end)
		if s.overdue[key] {
			result.entry.Text = s.tooLongRan(result.entry.Text)
		}
		result.ended = []string{key}
		return result, nil
	case s.clock.NowNs() >= command.DeadlineNs:
		result, err := s.cancelled(ctx, key)
		result.entry.Text = s.tooLongRan(result.entry.Text)
		result.ended = []string{key}
		return result, err
	}
	return callResult{
		entry:   resultEntry{Text: fmt.Sprintf("still running. handle: %s\noutput so far:\n%s", key, s.outputSoFar(key)), Breaks: true},
		running: map[string]runningCommand{key: command},
	}, nil
}

// cancelled cancels a command and gives its end as the result.
func (s *service) cancelled(ctx context.Context, key string) (callResult, error) {
	if err := s.cancel(key); err != nil {
		return callResult{}, err
	}
	got, err := s.wait(ctx, key, 0, false, true)
	if err != nil {
		return callResult{}, err
	}
	if got.end == nil {
		return s.notSentResult(true, key), nil
	}
	return s.commandResult(key, got.end), nil
}

// notSentResult is the result of a call whose action never started.
func (s *service) notSentResult(walled bool, key string) callResult {
	if !walled {
		return callResult{again: true}
	}
	result := notRun(notRunStopped)
	result.settled = []string{key}
	return result
}

func (s *service) commandResult(key string, end *corev1.End) callResult {
	text := s.commandEnd(key, end)
	done := end.GetOutcome() == corev1.Outcome_OUTCOME_DONE
	result := callResult{entry: resultEntry{Text: text, IsError: !done, Breaks: !done}, settled: []string{key}}
	if end.GetOutcome() == corev1.Outcome_OUTCOME_UNCERTAIN {
		result.entry.Uncertain = "command " + key
	}
	return result
}

// commandEnd says how a command ended, with what it printed. An end of a command that ran says both
// itself, so the text is the same after a restart; without it, only what was streamed is known.
func (s *service) commandEnd(key string, end *corev1.End) string {
	detail := &commandv1.StartEnd{}
	ran := end.GetOutcome() == corev1.Outcome_OUTCOME_DONE || end.GetOutcome() == corev1.Outcome_OUTCOME_CANCELLED
	if !ran || len(end.GetDetail()) == 0 || proto.Unmarshal(end.GetDetail(), detail) != nil {
		if printed := s.outputSoFar(key); printed != "" {
			return endText(end) + "\nwhat it printed:\n" + printed
		}
		return endText(end)
	}
	status := fmt.Sprintf("exit status %d", detail.GetExitStatus())
	if signal, ok := detail.GetHow().(*commandv1.StartEnd_Signal); ok {
		status = fmt.Sprintf("ended by signal %d", signal.Signal)
	}
	if end.GetOutcome() != corev1.Outcome_OUTCOME_DONE {
		status = endText(end) + "\n" + status
	}
	return status + "\n" + shorten(printedBy(detail), detail.GetOutputPath())
}

// printedBy puts the first and the last bytes of an output together. They overlap when the output is
// short.
func printedBy(detail *commandv1.StartEnd) string {
	head, tail := string(detail.GetHead()), string(detail.GetTail())
	total, have := detail.GetOutputBytes(), uint64(len(head)+len(tail))
	switch {
	case total > 0 && total < have:
		return head + tail[min(have-total, uint64(len(tail))):]
	case total > have || detail.GetDroppedBytes() > 0:
		return head + "\n[...]\n" + tail
	}
	return head + tail
}

func (s *service) outputSoFar(key string) string {
	if buffer := s.output[key]; buffer != nil {
		return lastRunes(string(buffer.data), resultTailChars)
	}
	return ""
}

// tooLongRan says of a command's end that the brain stopped it.
func (s *service) tooLongRan(end string) string {
	return fmt.Sprintf("stopped: a command may run for %s at most. %s", s.maxCommand(), end)
}

func (s *service) doWait(ctx context.Context, i int) (callResult, error) {
	answer := s.state.Answer
	input := handleInput{}
	if err := arguments(answer.Calls[i].Call.Input, &input); err != nil {
		return badCall("%v", err), nil
	}
	if answer.Walled {
		return s.stopAwaited(ctx, answer.Calls[i], input.Handle)
	}
	command, ok := s.state.Running[input.Handle]
	if !ok {
		return failed("no command with the handle %q is running. One that has ended was reported.", input.Handle), nil
	}
	if s.stopPending() {
		return callResult{again: true}, nil
	}
	if s.ends[input.Handle] == nil {
		never, err := s.neverSent(ctx, input.Handle)
		if err != nil || never {
			return neverStarted(input.Handle, command), err
		}
	}
	wait := waitFor(input.WaitSeconds)
	if s.ends[input.Handle] == nil {
		if wait == 0 {
			return callResult{entry: resultEntry{Text: "still running\noutput so far:\n" + s.outputSoFar(input.Handle)}}, nil
		}
		if err := s.noteWaiting(ctx, i); err != nil {
			return callResult{}, err
		}
	}
	return s.waitCommand(ctx, input.Handle, command, wait)
}

func (s *service) doStop(ctx context.Context, i int) (callResult, error) {
	answer := s.state.Answer
	input := handleInput{}
	if err := arguments(answer.Calls[i].Call.Input, &input); err != nil {
		return badCall("%v", err), nil
	}
	if answer.Walled {
		return s.stopAwaited(ctx, answer.Calls[i], input.Handle)
	}
	command, ok := s.state.Running[input.Handle]
	if !ok {
		return callResult{entry: resultEntry{Text: fmt.Sprintf("no command with the handle %q is running: it has ended.", input.Handle)}}, nil
	}
	if s.ends[input.Handle] == nil {
		never, err := s.neverSent(ctx, input.Handle)
		if err != nil {
			return callResult{}, err
		}
		if never {
			result := neverStarted(input.Handle, command)
			result.entry.IsError, result.entry.Breaks = false, false
			return result, nil
		}
		if err := s.noteWaiting(ctx, i); err != nil {
			return callResult{}, err
		}
	}
	result, err := s.cancelled(ctx, input.Handle)
	// A command that a stop call stopped, or found ended, is what was asked for.
	result.entry.IsError, result.entry.Breaks = false, false
	result.ended = []string{input.Handle}
	return result, err
}

// noteWaiting writes down that a call waits for a command, before it does: a stop that comes while
// it waits cancels the command, also after a restart.
func (s *service) noteWaiting(ctx context.Context, i int) error {
	if s.state.Answer.Calls[i].Waits {
		return nil
	}
	return s.write(ctx, &record{Waits: &i}, nil, nil)
}

// stopAwaited is a wait or a stop call behind a wall. A command that the call was waiting for is
// cancelled; one that it had not come to goes on.
func (s *service) stopAwaited(ctx context.Context, call callState, handle string) (callResult, error) {
	if _, ok := s.state.Running[handle]; !ok || !call.Waits {
		return notRun(notRunStopped), nil
	}
	result, err := s.cancelled(ctx, handle)
	result.ended = []string{handle}
	return result, err
}

// neverStarted is the result for a command that was called still running and of which the core has
// no action.
func neverStarted(key string, command runningCommand) callResult {
	result := failed("the command %s (%s) that was called still running was not started after all.", key, command.Script)
	result.settled, result.ended = []string{key}, []string{key}
	return result
}
