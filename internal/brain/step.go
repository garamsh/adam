package brain

import (
	"context"
	"encoding/json"
	"fmt"
	"slices"
	"time"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// load builds the state from the snapshot and the records that the core kept.
func (s *service) load(ctx context.Context) error {
	if len(s.snapshot) > 0 {
		if err := json.Unmarshal(s.snapshot, &s.state); err != nil {
			return fmt.Errorf("%w: the snapshot: %v", ErrDamagedLog, err)
		}
	}
	first := s.nextRecord - uint64(len(s.records))
	for i, data := range s.records {
		r := &record{}
		if err := json.Unmarshal(data, r); err != nil {
			// A last record that is cut off is dropped.
			if i == len(s.records)-1 {
				break
			}
			return fmt.Errorf("%w: record %d: %v", ErrDamagedLog, first+uint64(i), err)
		}
		s.state.apply(first+uint64(i), r)
	}
	s.records, s.snapshot = nil, nil
	if err := s.reportUse(); err != nil {
		return err
	}
	if !s.busy() {
		return s.rest()
	}
	if s.state.Starts >= deathLimit {
		if err := s.report(corev1.BrainActivity_BRAIN_ACTIVITY_STUCK, "the brain died five times at the same record"); err != nil {
			return err
		}
		return s.await(ctx, func() bool { return false })
	}
	return s.write(ctx, &record{Start: true}, nil, nil)
}

// busy says that the log holds work that the brain has to do.
func (s *service) busy() bool {
	st := &s.state
	return st.openCall() >= 0 || len(st.Texts) > 0 || st.ReportDue != "" || (st.Unseen && !st.Stopped)
}

// rest reports a brain that has nothing to do: idle, or still stuck when it gave its last task up.
func (s *service) rest() error {
	if s.state.Stuck != "" {
		return s.report(corev1.BrainActivity_BRAIN_ACTIVITY_STUCK, s.state.Stuck)
	}
	return s.report(corev1.BrainActivity_BRAIN_ACTIVITY_IDLE, "")
}

// step does the next thing that is due, or waits for something to arrive.
func (s *service) step(ctx context.Context) error {
	if err := s.takeIn(ctx); err != nil {
		return err
	}
	st := &s.state
	switch {
	case st.openCall() >= 0 && (!s.halted || st.Answer.Walled):
		return s.working(ctx, s.doCalls)
	case len(st.Texts) > 0 && !s.halted:
		return s.working(ctx, s.say)
	case st.ReportDue != "" && st.openCall() < 0 && !s.halted:
		return s.working(ctx, s.writeReport)
	case st.Unseen && !st.Stopped && !s.halted && st.openCall() < 0 && len(st.Texts) == 0:
		return s.working(ctx, s.ask)
	}
	if !s.busy() {
		// A snapshot at the end of a task, when every call has a result and every text its end.
		if st.Task == nil && st.openCall() < 0 && s.nextRecord > 1 && s.snapshotted != s.nextRecord-1 && s.written {
			if err := s.writeSnapshot(ctx); err != nil {
				return err
			}
			return nil
		}
		if err := s.rest(); err != nil {
			return err
		}
	}
	return s.idle(ctx)
}

func (s *service) working(ctx context.Context, do func(context.Context) error) error {
	// A brain that waits for the model or has given up keeps saying so until something happens.
	if s.activity != corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_MODEL {
		if err := s.report(corev1.BrainActivity_BRAIN_ACTIVITY_WORKING, ""); err != nil {
			return err
		}
	}
	return do(ctx)
}

// idle waits for the next message, or for the end of the time a running command has.
func (s *service) idle(ctx context.Context) error {
	_, err := s.receive(ctx, nil)
	return err
}

// takeIn writes down what the core kept for the brain: inputs, and the ends of commands that were
// left running.
func (s *service) takeIn(ctx context.Context) error {
	if err := s.askRunning(ctx); err != nil {
		return err
	}
	r := &record{}
	var held []uint64
	var settled []string
	stopped := false
	taken := 0
	for _, input := range s.inbox {
		// A stop ends the record: what came after it is written after it.
		if stopped {
			break
		}
		taken++
		held = append(held, input.GetNumber())
		switch what := input.GetWhat().(type) {
		case *pluginv1.Input_Said:
			said := what.Said.GetHeard().GetText()
			r.Notes = append(r.Notes, noteEntry{
				Text:  fmt.Sprintf("Message from %s:\n%s%s", what.Said.GetSource(), said, attachmentNote(what.Said.GetHeard().GetAttachments())),
				Said:  said,
				Input: input.GetNumber(),
			})
		case *pluginv1.Input_Cancel:
			r.Stop = &stopEntry{Reason: reasonOf("cancelled by the host", what.Cancel.GetReason()), Report: true}
			stopped = true
		case *pluginv1.Input_Halted:
			r.Stop = &stopEntry{Reason: reasonOf("the body was halted by "+what.Halted.GetBy(), what.Halted.GetReason()), Report: true}
			stopped = true
		case *pluginv1.Input_LateAnswer:
			s.takeLate(what.LateAnswer, r)
		}
	}
	s.takeEnds(r, &settled)
	if s.state.Task != nil {
		for _, name := range s.gone {
			r.Notes = append(r.Notes, noteEntry{Text: "The device " + name + " went away."})
		}
	}
	s.gone = nil
	if stopped && s.unused {
		r.Stop.Reason += "; the answer of the model that was under way was not used"
	}
	if len(held) == 0 && len(r.Notes) == 0 {
		return nil
	}
	if stopped {
		s.giveUp(r, &settled)
	}
	if s.state.Task == nil && !stopped && slices.ContainsFunc(r.Notes, func(n noteEntry) bool { return n.Input != 0 }) {
		r.Begin = s.begin()
	}
	// The core forgets an input with the record that holds it, so an idle brain says first that it
	// has work: between the two, the body would be idle. So does a stuck one with no work.
	if len(held) > 0 && (s.activity == corev1.BrainActivity_BRAIN_ACTIVITY_IDLE || s.activity == corev1.BrainActivity_BRAIN_ACTIVITY_STUCK) {
		if err := s.report(corev1.BrainActivity_BRAIN_ACTIVITY_WORKING, ""); err != nil {
			return err
		}
	}
	if err := s.write(ctx, r, held, settled); err != nil {
		return err
	}
	s.inbox = s.inbox[taken:]
	if stopped {
		s.unused = false
	}
	return nil
}

func reasonOf(what, detail string) string {
	if detail == "" {
		return what
	}
	return what + " (" + detail + ")"
}

// giveUp adds to the record of a stop what this process knows was not sent: the calls it has not
// begun, and the texts.
func (s *service) giveUp(r *record, settled *[]string) {
	st := &s.state
	if answer := st.Answer; answer != nil && s.fresh {
		for i := s.attempted; i < len(answer.Calls); i++ {
			if !answer.Calls[i].Done {
				r.Results = append(r.Results, resultEntry{Call: i, Text: notRunStopped, IsError: true, Breaks: true})
			}
		}
	}
	for _, text := range st.Texts {
		if key := s.textKey(text.Record); s.fresh && !s.sent[key] {
			r.TextEnds = append(r.TextEnds, text.Record)
			*settled = append(*settled, key)
		}
	}
}

// begin starts a task: its instructions and tools stay as they are until it is over.
func (s *service) begin() *beginEntry {
	return &beginEntry{Prefix: s.newPrefix(), AtNs: s.clock.NowNs()}
}

func (s *service) until(deadlineNs int64) time.Duration {
	return max(time.Duration(deadlineNs-s.clock.NowNs()), 0)
}

func attachmentNote[T interface{ GetName() string }](attachments []T) string {
	text := ""
	for _, a := range attachments {
		text += "\n[attachment " + a.GetName() + " was not passed on]"
	}
	return text
}
