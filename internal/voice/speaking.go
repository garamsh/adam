package voice

import (
	"fmt"
	"slices"
	"time"

	"google.golang.org/protobuf/proto"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	speakerv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/speaker/v1alpha1"
)

// answer is one answer of the model, until the speaker is done with it.
type answer struct {
	id string
	// call is the conversation it belongs to.
	call *call
	// over says that the model is done with it, and cut that no more of it is played.
	over, cut bool
	playing   []*utterance
	// parts are those of which sound has come.
	parts []part
}

// part names one part of an answer in the conversation.
type part struct {
	item   string
	number int
}

// utterance is the sound of one part of an answer: one `play` of the speaker.
type utterance struct {
	key  string
	item string
	part int
	// sound is what may have to be sent, from the position start on.
	sound []byte
	start uint64
	// sent is up to where pieces went out, and reached how far the speaker is.
	sent, reached uint64
	maxAhead      uint64
	// whole says that all of the sound is there, and closed that the last piece went out.
	whole, closed bool
	// waits says that a piece was refused, so that the next one waits for the next word of the
	// speaker.
	waits bool
	cut   bool
}

// end is up to where there is sound.
func (u *utterance) end() uint64 { return u.start + uint64(len(u.sound)/bytesPerSample) }

// ask puts what was said in text to the model, and asks for an answer when one is owed.
func (s *service) ask(now time.Time) error {
	if !s.talking() || s.quiet() || s.speaker == nil || s.cutting() {
		return nil
	}
	owed := s.again
	for _, said := range s.said {
		owed = owed || said.answer == nil
		if said.put {
			continue
		}
		said.put = true
		if err := s.tell(Said{Text: said.text}); err != nil || !s.talking() {
			return err
		}
	}
	// The model answers speech by itself, and the text before it in the same answer.
	if !owed || s.asked || s.speaking || s.active != nil || now.Before(s.askAt) {
		return nil
	}
	s.asked, s.spokeAt = true, now
	return s.tell(Answer{})
}

// cutting says that it is not known yet how much was heard of an answer that was cut off. The model is
// told before it is asked for the next one.
func (s *service) cutting() bool {
	return slices.ContainsFunc(s.answers, func(a *answer) bool { return a.cut && len(a.playing) > 0 })
}

func (s *service) onAnswerBegan(e AnswerBegan) error {
	a := &answer{id: e.Answer, call: s.call}
	s.answers = append(s.answers, a)
	s.active = a
	unwanted := s.unwanted || s.quiet() || s.speaking
	s.asked, s.unwanted = false, false
	if unwanted {
		a.cut = true
		return s.tell(StopAnswer{Answer: a.id})
	}
	s.again = false
	for _, said := range s.said {
		if said.put && said.answer == nil {
			said.answer = a
		}
	}
	return nil
}

// onAnswerRefused asks again: at once when the answer is over that the model gives by itself, and
// after a while when it gives none.
func (s *service) onAnswerRefused(e Refused) {
	s.asked, s.unwanted = false, false
	if s.active != nil {
		s.takeBack(s.active)
		return
	}
	s.answerFailed(e.Reason)
}

// takeBack has what this answer is to be answered by another.
func (s *service) takeBack(a *answer) {
	for _, said := range s.said {
		if said.answer == a {
			said.answer = nil
		}
	}
}

func (s *service) answerFailed(reason string) {
	s.tries++
	if s.tries >= answerTries {
		s.giveUp("the model gives no answer: " + reason)
		return
	}
	s.askAt = time.Now().Add(s.backoff(s.tries))
}

func (s *service) onSound(e AnswerSound) error {
	a := s.active
	if a == nil || a.id != e.Answer {
		return nil
	}
	came := part{e.Item, e.Part}
	first := !slices.Contains(a.parts, came)
	if first {
		a.parts = append(a.parts, came)
	}
	u := a.find(e.Item, e.Part)
	if a.cut || u == nil && s.speaker == nil {
		if first {
			// Nobody hears any of it.
			if err := s.tell(CutOff{Item: e.Item, Part: e.Part}); err != nil {
				return err
			}
		}
		return s.stop(a)
	}
	if u == nil {
		var err error
		if u, err = s.play(a, e.Item, e.Part); err != nil {
			return err
		}
	}
	u.sound = append(u.sound, e.Samples...)
	return s.feed(u)
}

func (a *answer) find(item string, part int) *utterance {
	for _, u := range a.playing {
		if u.item == item && u.part == part {
			return u
		}
	}
	return nil
}

// play opens an output on the speaker.
func (s *service) play(a *answer, item string, part int) (*utterance, error) {
	arguments, err := proto.Marshal(&speakerv1.Play{Format: &speakerv1.Format{Rate: Rate, Channels: 1}})
	if err != nil {
		return nil, fmt.Errorf("encode a play: %w", err)
	}
	content, err := proto.Marshal(&corev1.ActionContent{Device: s.speaker.GetName(), Type: "play", Arguments: arguments})
	if err != nil {
		return nil, fmt.Errorf("encode an action: %w", err)
	}
	u := &utterance{key: s.prefix + s.config.NewID(), item: item, part: part, maxAhead: s.speaker.GetLimits().GetMaxAhead()}
	a.playing = append(a.playing, u)
	return u, s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_SendAction{SendAction: &pluginv1.SendAction{
		Content:      content,
		RunId:        s.config.RunID,
		DeviceNumber: s.speaker.GetNumber(),
		Epoch:        s.speaker.GetEpoch(),
		ValidForMs:   uint32(startWithin / time.Millisecond),
		RepeatKey:    u.key,
	}}})
}

// feed sends as much of the sound as the speaker takes.
func (s *service) feed(u *utterance) error {
	for !u.cut && !u.closed && !u.waits {
		next := min(u.end(), u.sent+pieceSamples, u.reached+u.maxAhead)
		last := u.whole && next == u.end()
		if next <= u.sent && !last {
			return nil
		}
		piece := &corev1.Piece{Position: u.sent, NextPosition: next, Last: last}
		if next > u.sent {
			data, err := proto.Marshal(&speakerv1.Sound{Samples: u.sound[(u.sent-u.start)*bytesPerSample : (next-u.start)*bytesPerSample]})
			if err != nil {
				return fmt.Errorf("encode a piece: %w", err)
			}
			piece.Data = data
		}
		if err := s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_SendPiece{SendPiece: &pluginv1.SendPiece{RepeatKey: u.key, Piece: piece}}}); err != nil {
			return err
		}
		u.sent, u.closed = next, last
	}
	return nil
}

func (s *service) utterance(key string) (*answer, *utterance) {
	for _, a := range s.answers {
		for _, u := range a.playing {
			if u.key == key {
				return a, u
			}
		}
	}
	return nil, nil
}

func (s *service) onReached(m *pluginv1.OutputReached) error {
	_, u := s.utterance(m.GetRepeatKey())
	if u == nil {
		return nil
	}
	u.reached, u.waits = m.GetPosition(), false
	if u.reached > u.start && u.reached <= u.end() {
		u.sound = u.sound[(u.reached-u.start)*bytesPerSample:]
		u.start = u.reached
	}
	return s.feed(u)
}

func (s *service) onPieceRefused(m *pluginv1.PieceRefused) error {
	_, u := s.utterance(m.GetRepeatKey())
	if u == nil {
		return nil
	}
	if at := m.GetPosition(); at >= u.start && at <= u.sent {
		u.sent, u.closed, u.waits = at, false, true
	}
	return nil
}

func (s *service) onSoundEnded(e SoundEnded) error {
	if s.active == nil || s.active.id != e.Answer {
		return nil
	}
	if u := s.active.find(e.Item, e.Part); u != nil {
		u.whole = true
		return s.feed(u)
	}
	return nil
}

func (s *service) onAnswerEnded(e AnswerEnded) error {
	if e.Use != nil {
		s.log.uses = append(s.log.uses, *e.Use)
	}
	a := s.active
	if a == nil || a.id != e.Answer {
		return nil
	}
	a.over, s.active = true, nil
	switch {
	case a.cut:
	case e.Outcome == OutcomeStopped:
		return s.cut(a)
	case e.Outcome == OutcomeFailed:
		s.takeBack(a)
		s.again = true
		s.answerFailed(e.Reason)
		return s.cut(a)
	default:
		s.trouble, s.tries = "", 0
	}
	for _, u := range a.playing {
		u.whole = true
		if err := s.feed(u); err != nil {
			return err
		}
	}
	return nil
}

// onEnd takes the end of an output, also of one from before a restart.
func (s *service) onEnd(key string, end *corev1.End) error {
	s.log.settled = append(s.log.settled, key)
	heard := uint64(0)
	if _, u := s.utterance(key); u != nil {
		heard = u.reached
	}
	if end.Position != nil {
		heard = end.GetPosition()
	}
	return s.onPlayed(key, end.GetOutcome(), heard)
}

// onPlayed tells the model how much was heard of an utterance that was not heard to its end.
func (s *service) onPlayed(key string, outcome corev1.Outcome, heard uint64) error {
	a, u := s.utterance(key)
	if u == nil {
		return nil
	}
	a.playing = slices.DeleteFunc(a.playing, func(other *utterance) bool { return other == u })
	if outcome == corev1.Outcome_OUTCOME_DONE {
		return nil
	}
	if a.call == s.call {
		if err := s.tell(CutOff{Item: u.item, Part: u.part, HeardMs: heard * 1000 / Rate}); err != nil {
			return err
		}
	}
	return s.stop(a)
}

// stop has no more of an answer given or played.
func (s *service) stop(a *answer) error {
	if a == s.active && !a.cut {
		a.cut = true
		if err := s.tell(StopAnswer{Answer: a.id}); err != nil {
			return err
		}
	}
	return s.cut(a)
}

// cut stops what plays of an answer and drops what still comes of it.
func (s *service) cut(a *answer) error {
	a.cut = true
	for _, u := range a.playing {
		if u.cut {
			continue
		}
		u.cut = true
		if err := s.cancel(u.key); err != nil {
			return err
		}
	}
	return nil
}

// cutOff stops all that plays. The model stops its answer by itself.
func (s *service) cutOff() error {
	for _, a := range s.answers {
		if err := s.cut(a); err != nil {
			return err
		}
	}
	return nil
}

// stopAnswering stops all that plays, and the model too.
func (s *service) stopAnswering() error {
	s.unwanted = s.asked
	if s.active != nil {
		if err := s.stop(s.active); err != nil {
			return err
		}
	}
	return s.cutOff()
}

func (s *service) cancel(key string) error {
	return s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_CancelAction{CancelAction: &pluginv1.CancelAction{RepeatKey: key}}})
}

// finish lets go of the answers that are over and played, and of what they answered.
func (s *service) finish() {
	s.answers = slices.DeleteFunc(s.answers, func(a *answer) bool {
		if !a.over || len(a.playing) > 0 {
			return false
		}
		s.said = slices.DeleteFunc(s.said, func(said *saidInput) bool {
			if said.answer == a {
				s.log.finished = append(s.log.finished, said.number)
			}
			return said.answer == a
		})
		return true
	})
}
