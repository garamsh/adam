package brain

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

const millionTokens = 1_000_000

// ask asks the model once and writes its whole answer down. A limit, a failure that asking again
// does not help and a model that goes round in circles end the task instead.
func (s *service) ask(ctx context.Context) error {
	if s.state.Task == nil {
		return s.write(ctx, &record{Begin: s.begin()}, nil, nil)
	}
	if reason := s.stopReason(); reason != "" {
		return s.stop(ctx, reason)
	}
	if task := s.state.Task; task.Same >= sameCallWarn && !task.Warned {
		note := noteEntry{Text: "You have made the same call with the same result several times in a row. Try something else or say what stands in the way.", Repeats: true}
		return s.write(ctx, &record{Notes: []noteEntry{note}}, nil, nil)
	}
	if s.estimate() > s.summaryThreshold() {
		return s.summarize(ctx)
	}
	answer, got, err := s.call(ctx, s.request())
	if err != nil || !got {
		var failure *Failure
		if errors.As(err, &failure) && failure.Kind == FailureTooLong {
			return s.tooLong(ctx)
		}
		if failure != nil {
			return s.rejected(ctx, failure)
		}
		return err
	}
	s.askedTooLong = false
	return s.takeAnswer(ctx, answer)
}

// spentOut is why the task may spend no more, or empty. Every call of the model counts: a repeated
// one, one for a summary and one after a restart.
func (s *service) spentOut() string {
	task, limits := s.state.Task, s.config.Settings.GetLimits()
	if task == nil {
		return ""
	}
	if limits.GetMaxCostMicrousd() > 0 && task.CostMicro >= limits.GetMaxCostMicrousd() {
		return "the limit of cost was reached"
	}
	if left, limited := s.timeLeft(); limited && left <= 0 {
		return "the limit of time was reached"
	}
	return ""
}

// timeLeft is the time the task has left, when the spec limits it.
func (s *service) timeLeft() (time.Duration, bool) {
	task, limit := s.state.Task, s.config.Settings.GetLimits().GetMaxTimeMs()
	if task == nil || limit == 0 {
		return 0, false
	}
	return max(time.Duration(limit)*time.Millisecond-time.Duration(s.clock.NowNs()-task.StartNs), 0), true
}

// stopReason is why the task may not go on, or empty.
func (s *service) stopReason() string {
	task, limits := s.state.Task, s.config.Settings.GetLimits()
	if reason := s.spentOut(); reason != "" {
		return reason
	}
	switch {
	case limits.GetMaxSteps() > 0 && task.Steps >= limits.GetMaxSteps():
		return fmt.Sprintf("the limit of %d steps was reached", limits.GetMaxSteps())
	case task.Empties >= emptyLimit:
		return "the answer was empty three times in a row"
	case task.CutOffs >= cutOffLimit:
		return "the answer was cut off at its length limit three times in a row"
	case task.BadCalls >= badCallLimit:
		return "three tool calls in a row could not be carried out"
	case task.Same >= sameCallLimit:
		return "the same call gave the same result eight times in a row"
	case task.SmallSummaries >= 2:
		return "the conversation cannot be made shorter"
	}
	return ""
}

func (s *service) stop(ctx context.Context, reason string) error {
	return s.write(ctx, &record{Stop: &stopEntry{Reason: reason, Report: true}}, nil, nil)
}

// rejected stops the task for a failure that asking again does not help.
func (s *service) rejected(ctx context.Context, failure *Failure) error {
	reason, stuck := "the model's API did not take the request: "+failure.Reason, ""
	switch failure.Kind {
	case FailureKey:
		stuck = "the model's API refused the key"
	case FailureBlocked:
		// The request never got to the model's API.
		reason, stuck = failure.Reason, failure.Reason
	}
	if err := s.write(ctx, &record{Stop: &stopEntry{Reason: reason, Report: true, Stuck: stuck, Cause: failure.Cause}}, nil, nil); err != nil {
		return err
	}
	if stuck == "" {
		return nil
	}
	return s.report(corev1.BrainActivity_BRAIN_ACTIVITY_STUCK, stuck)
}

// call asks the model, again for as long as that can help. It returns false when a cancel, a halt
// or a limit ended the call: its answer is not used. What a call without an answer used is written
// down here; the caller writes down what an answer used.
func (s *service) call(ctx context.Context, request Request) (Answer, bool, error) {
	delay := firstRetry
	unreadable := 0
	var failedSince int64
	for tries := 1; ; tries++ {
		if s.spentOut() != "" {
			return Answer{}, false, nil
		}
		answer, got, err := s.callOnce(ctx, request)
		if !got {
			if err := s.spend(ctx, answer.Usage); err != nil {
				return Answer{}, false, err
			}
		}
		var failure *Failure
		if !errors.As(err, &failure) {
			if got && s.activity == corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_MODEL {
				return answer, got, s.report(corev1.BrainActivity_BRAIN_ACTIVITY_WORKING, "")
			}
			return answer, got, err
		}
		switch failure.Kind {
		case FailureRetry:
		case FailureUnreadable:
			if unreadable++; unreadable >= unreadableLimit {
				return Answer{}, false, &Failure{Kind: FailureRejected, Reason: failure.Reason}
			}
		default:
			return Answer{}, false, err
		}
		if tries == 1 {
			failedSince = s.clock.NowNs()
		}
		wait := failure.RetryAfter
		if wait == 0 {
			// The random part takes up to half away, so that many brains do not ask at once.
			wait = delay - time.Duration(s.config.Jitter()*float64(delay/2))
		}
		delay = min(2*delay, longestRetry)
		if tries >= patientTries {
			wait = patientRetry
		}
		if left, limited := s.timeLeft(); limited {
			wait = min(wait, left)
		}
		stopped, err := s.waitForModel(ctx, wait, failedSince, failure)
		if err != nil || stopped {
			return Answer{}, false, err
		}
	}
}

// waitForModel waits before the next try. Once the model's API has failed for quietWait, it tells the
// host, which is once for all tries until an answer. It returns true when a cancel or a halt came.
func (s *service) waitForModel(ctx context.Context, wait time.Duration, failedSince int64, failure *Failure) (bool, error) {
	quiet := s.until(failedSince + quietWait.Nanoseconds())
	if quiet >= wait {
		return s.pause(ctx, wait)
	}
	if stopped, err := s.pause(ctx, quiet); err != nil || stopped {
		return stopped, err
	}
	if err := s.tell(&pluginv1.BrainReport{
		Activity: corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_MODEL,
		Message:  "waiting for the model: " + failure.Reason,
		Cause:    failure.Cause.contract(),
	}); err != nil {
		return false, err
	}
	return s.pause(ctx, wait-quiet)
}

func (s *service) costOf(u Usage) uint64 {
	price := s.model.GetPrice()
	return (u.Input*price.GetInput() + u.CacheWrite*price.GetCacheWrite() + u.CacheRead*price.GetCacheRead() + u.Output*price.GetOutput()) / millionTokens
}

// spend writes down and reports a call that used something and whose answer is not kept.
func (s *service) spend(ctx context.Context, u Usage) error {
	if u == (Usage{}) {
		return nil
	}
	if err := s.write(ctx, &record{Spent: &spentEntry{Model: s.model.GetName(), Usage: u, CostMicro: s.costOf(u)}}, nil, nil); err != nil {
		return err
	}
	return s.reportUse()
}

// pause waits, unless a cancel or a halt comes.
func (s *service) pause(ctx context.Context, d time.Duration) (bool, error) {
	timer := s.clock.After(d)
	for !s.stopPending() {
		fired, err := s.receive(ctx, timer)
		if err != nil || fired {
			return false, err
		}
	}
	return true, nil
}

// callOnce is one request. A cancel or a halt ends it at once, and so do the task's limit of time
// and a stream that is silent for too long. A call that gives no answer still says what it used.
func (s *service) callOnce(ctx context.Context, request Request) (Answer, bool, error) {
	if s.stopPending() {
		return Answer{}, false, nil
	}
	callCtx, cancel := context.WithCancel(ctx)
	defer cancel()
	type outcome struct {
		answer Answer
		err    error
	}
	done := make(chan outcome, 1)
	alive := make(chan struct{}, 1)
	go func() {
		answer, err := s.provider.Answer(callCtx, request, func() {
			select {
			case alive <- struct{}{}:
			default:
			}
		})
		done <- outcome{answer, err}
	}()
	silence := s.clock.After(streamSilence)
	var late <-chan time.Time
	if left, limited := s.timeLeft(); limited {
		late = s.clock.After(left)
	}
	for {
		select {
		case o := <-done:
			return o.answer, o.err == nil, o.err
		case <-alive:
			silence = s.clock.After(streamSilence)
		case <-silence:
			cancel()
			o := <-done
			return o.answer, false, &Failure{Kind: FailureRetry, Reason: "the stream was silent for too long"}
		case <-late:
			cancel()
			o := <-done
			return o.answer, false, nil
		case <-s.overdueTimer():
			if err := s.stopOverdue(); err != nil {
				return Answer{}, false, err
			}
		case message := <-s.messages:
			s.handle(message)
			if s.stopPending() {
				cancel()
				o := <-done
				s.unused = true
				return o.answer, false, nil
			}
		case err := <-s.closed:
			return Answer{}, false, fmt.Errorf("read from the core: %w", err)
		case <-ctx.Done():
			return Answer{}, false, ctx.Err()
		}
	}
}

// takeAnswer writes a whole answer down, with what follows from it.
func (s *service) takeAnswer(ctx context.Context, answer Answer) error {
	r := &record{Reply: &answerEntry{
		Raw:       answer.Raw,
		Text:      answer.Text,
		Calls:     answer.Calls,
		Stop:      answer.Stop,
		Model:     s.model.GetName(),
		Usage:     answer.Usage,
		CostMicro: s.costOf(answer.Usage),
		AtNs:      s.clock.NowNs(),
	}}
	switch {
	case answer.Stop == StopRefused:
		r.Stop = &stopEntry{Reason: "the model refused to answer", Report: true}
	case answer.Stop == StopDone && len(answer.Calls) == 0 && strings.TrimSpace(answer.Text) != "":
		r.Text = &textState{Text: answer.Text, Answers: s.state.Unanswered}
	}
	s.attempted, s.fresh = 0, true
	if err := s.write(ctx, r, nil, nil); err != nil {
		return err
	}
	return s.reportUse()
}

// reportUse tells the host what the newest call used. A report that may not have been sent before a
// restart is sent again.
func (s *service) reportUse() error {
	use := s.state.Billed
	if use == nil {
		return nil
	}
	return s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_ModelUseReport{ModelUseReport: &pluginv1.ModelUseReport{Use: &corev1.ModelUse{
		Model:            use.Model,
		InputTokens:      use.Usage.Input,
		CacheWriteTokens: use.Usage.CacheWrite,
		CacheReadTokens:  use.Usage.CacheRead,
		OutputTokens:     use.Usage.Output,
		Call:             s.textKey(use.Record),
	}}}})
}
