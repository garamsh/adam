package brain

import (
	"context"
	"fmt"
	"strings"

	textv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
)

// minorOfCause is the minor version of the kind `text` that brought Say.cause.
const minorOfCause = 1

// contract is the cause as the contracts name it.
func (c Cause) contract() textv1.Cause {
	switch c {
	case CauseKey:
		return textv1.Cause_CAUSE_KEY_REFUSED
	case CauseBalance:
		return textv1.Cause_CAUSE_BALANCE_EMPTY
	case CauseLimit:
		return textv1.Cause_CAUSE_USAGE_LIMIT
	case CauseOther:
	}
	return textv1.Cause_CAUSE_OTHER
}

// say sends the oldest text that is due, waits for its end and writes it down. One from before a
// stop is sent no more: it is only looked up.
func (s *service) say(ctx context.Context) error {
	text := s.state.Texts[0]
	key := s.textKey(text.Record)
	device, err := s.device("text", "")
	if err != nil {
		// Without a device to speak on the text waits for one.
		return s.idle(ctx)
	}
	say := &textv1.Say{Text: text.Text, Purpose: textv1.Purpose_PURPOSE_ANSWER, Answers: text.Answers}
	if text.Report {
		say.Purpose = textv1.Purpose_PURPOSE_REPORT
		// An older device refuses a field that it does not know.
		if device.GetKind().GetMinor() >= minorOfCause {
			say.Cause = text.Cause.contract()
		}
	}
	walled := text.Walled
	got, err := s.finish(ctx, action{key: key, device: device.GetName(), typ: "say", args: say}, walled)
	if err != nil {
		return err
	}
	// A halt before the text left holds it until the stop is written down.
	if got.end == nil && (!got.notSent || !walled) {
		return nil
	}
	return s.write(ctx, &record{TextEnds: []uint64{text.Record}}, nil, []string{key})
}

// writeReport makes the report of a stop due: what was done and what is left.
func (s *service) writeReport(ctx context.Context) error {
	b := &strings.Builder{}
	fmt.Fprintf(b, "I stopped: %s.", s.state.ReportDue)
	if task := s.state.Reported; task != nil {
		fmt.Fprintf(b, "\nSteps taken: %d.", task.Steps)
		if len(task.Changed) > 0 {
			fmt.Fprintf(b, "\nFiles changed: %s.", strings.Join(task.Changed, ", "))
		}
		if len(task.Uncertain) > 0 {
			fmt.Fprintf(b, "\nCannot tell what became of: %s.", strings.Join(task.Uncertain, ", "))
		}
	}
	for key, command := range s.state.Running {
		fmt.Fprintf(b, "\nStill running: %s (%s).", command.Script, key)
	}
	if answer := s.state.Answer; answer != nil {
		for _, call := range answer.Calls {
			if call.Result == notRunStopped || call.Result == notRunBroken {
				fmt.Fprintf(b, "\nNot run: %s %s.", call.Call.Name, call.Call.Input)
			}
		}
	}
	if last := s.lastWords(); last != "" {
		fmt.Fprintf(b, "\nWhat I said last about the work:\n%s", last)
	}
	return s.write(ctx, &record{Text: &textState{Text: b.String(), Report: true, Cause: s.state.ReportCause, Answers: s.state.Unanswered}}, nil, nil)
}

// lastWords is the text of the newest answer that had one, in the task that was stopped.
func (s *service) lastWords() string {
	for i := len(s.state.Turns) - 1; i >= 0; i-- {
		if turn := s.state.Turns[i]; turn.Role == RoleAssistant && turn.Text != "" {
			return turn.Text
		}
	}
	return ""
}
