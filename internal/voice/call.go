package voice

import (
	"context"
	"errors"
	"time"
)

// call is one conversation with the API, or the try to have one.
type call struct {
	commands chan Command
	hangUp   context.CancelFunc
	// since is when the conversation was there, or zero while it is being opened.
	since time.Time
}

// fromCall is what came of a call: that it is there, an event, or why it is over.
type fromCall struct {
	call   *call
	opened bool
	event  Event
	err    error
}

// wantsCall says whether there is something to talk to the API for.
func (s *service) wantsCall() bool {
	return !s.quiet() && s.speaker != nil && (s.microphone != nil || len(s.said) > 0)
}

// talking says that there is a conversation.
func (s *service) talking() bool { return s.call != nil && !s.call.since.IsZero() }

func (s *service) open(ctx context.Context) {
	ctx, cancel := context.WithCancel(ctx)
	c := &call{commands: make(chan Command, commandsWaiting), hangUp: cancel}
	s.call = c
	setup := Setup{
		Model:           s.model.GetName(),
		Instructions:    s.config.Settings.GetInstructions(),
		MaxAnswerTokens: s.model.GetMaxAnswerTokens(),
	}
	tell := func(from fromCall) bool {
		from.call = c
		select {
		case s.calls <- from:
			return true
		case <-ctx.Done():
			return false
		}
	}
	go func() {
		conversation, err := s.api.Open(ctx, setup)
		if err != nil {
			tell(fromCall{err: err})
			return
		}
		defer conversation.Close()
		if !tell(fromCall{opened: true}) {
			return
		}
		go func() {
			for {
				select {
				case command := <-c.commands:
					if err := conversation.Send(ctx, command); err != nil {
						tell(fromCall{err: err})
						return
					}
				case <-ctx.Done():
					return
				}
			}
		}()
		for {
			event, err := conversation.Next(ctx)
			if !tell(fromCall{event: event, err: err}) || err != nil {
				return
			}
		}
	}()
}

// tell gives the API a command. Without a conversation there is nobody to tell.
func (s *service) tell(command Command) error {
	if !s.talking() {
		return nil
	}
	select {
	case s.call.commands <- command:
		return nil
	default:
		return s.callLost(&Failure{Kind: FailureRetry, Reason: "the API takes nothing in"})
	}
}

func (s *service) onCall(from fromCall) error {
	if from.call != s.call {
		return nil
	}
	s.spokeAt = time.Now()
	if from.err != nil {
		return s.callLost(from.err)
	}
	if from.opened {
		return s.onOpened()
	}
	switch e := from.event.(type) {
	case SpeechBegan:
		s.speaking = true
		return s.cutOff()
	case SpeechEnded:
		s.speaking = false
	case AnswerBegan:
		return s.onAnswerBegan(e)
	case AnswerSound:
		return s.onSound(e)
	case SoundEnded:
		return s.onSoundEnded(e)
	case AnswerEnded:
		return s.onAnswerEnded(e)
	case Refused:
		s.config.Log.Warn("the API refused a command", "why", e.Reason)
		if e.Answer {
			s.onAnswerRefused(e)
		}
	}
	return nil
}

func (s *service) onOpened() error {
	s.call.since = time.Now()
	s.trouble = ""
	if len(s.held) > 0 {
		if err := s.tell(Heard{Samples: s.held}); err != nil {
			return err
		}
		s.held = nil
	}
	return nil
}

// callLost ends the conversation. What was being answered is asked again in the next one.
func (s *service) callLost(err error) error {
	failure := &Failure{Reason: "the connection to the API broke"}
	errors.As(err, &failure)
	if s.talking() && time.Since(s.call.since) > longestRetry {
		s.failures = 0
	}
	s.call.hangUp()
	s.call = nil
	s.asked, s.unwanted, s.speaking = false, false, false
	if a := s.active; a != nil {
		a.over, s.active = true, nil
		if !a.cut {
			s.takeBack(a)
		}
		if err := s.cut(a); err != nil {
			return err
		}
	}
	for _, said := range s.said {
		said.put = false
	}
	// What was heard is gone with the conversation.
	s.again = false
	s.failure = failure.Reason
	s.failures++
	if failure.Kind == FailureNeedsPerson {
		s.giveUp(failure.Reason)
		s.callAt = time.Now().Add(longestRetry)
		return nil
	}
	s.callAt = time.Now().Add(s.backoff(s.failures))
	return nil
}

// backoff is how long to wait after so many failures in a row.
func (s *service) backoff(failures int) time.Duration {
	wait := firstRetry
	for ; failures > 1 && wait < longestRetry; failures-- {
		wait *= 2
	}
	wait = min(wait, longestRetry)
	return wait/2 + time.Duration(s.config.Jitter()*float64(wait/2))
}
