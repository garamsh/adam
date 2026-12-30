//go:build unix

package conformance_test

import (
	"context"
	"os"
	"slices"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/pkg/sdk/conformance"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	speakerv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/speaker/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

const (
	speakerKind = "adam.garam.sh/speaker/v1alpha1"
	// playTick is how often it hands sound to the air.
	playTick = 5 * time.Millisecond
	// maxAhead is one second of its format.
	maxAhead = 48_000
)

var playFormat = &speakerv1alpha1.Format{Rate: 48_000, Channels: 1}

// A speaker written in Go passes the suite that the fake one in Rust passes.
func TestRun_ASpeakerInGoPassesTheSuiteOfItsKind(t *testing.T) {
	conformance.Run(t, "speaker", conformance.Subject{
		Arguments: []string{"plugin", "speaker"},
		Settings:  map[string]string{"heard": "{folder}/heard"},
	})
}

// speaker writes what is heard to a file, as fast as a real one plays.
type speaker struct {
	session *plugin.Session
	heard   *os.File
	// plays are heard one after another.
	plays []*play
	// until is until when the sound went that was heard last.
	until time.Time
}

// play is an output that has not ended.
type play struct {
	key     string
	sending uint32
	waits   []byte
	heard   uint64
	// told is the position that was last told.
	told  uint64
	whole bool
}

func runSpeaker() error {
	session, info, err := openPlugin(speakerKind)
	if err != nil {
		return err
	}
	defer session.Close()
	heard, err := os.OpenFile(info.GetSettings().GetFields()["heard"].GetStringValue(), os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	defer heard.Close()
	values, err := proto.Marshal(&speakerv1alpha1.Values{Formats: []*speakerv1alpha1.Format{playFormat}})
	if err != nil {
		return err
	}
	err = session.Register(&pluginv1alpha1.RegisterUnit{
		Unit:  info.GetPlugin(),
		Reach: pluginv1alpha1.Reach_REACH_ELSEWHERE,
		Devices: []*pluginv1alpha1.DeviceOffer{{
			Name: info.GetPlugin() + ".speaker", Kind: session.Kind(speakerKind), Values: values,
			Limits: &corev1alpha1.DeviceLimits{MaxAhead: maxAhead},
		}},
	})
	if err != nil {
		return err
	}
	s := &speaker{session: session, heard: heard, until: time.Now()}
	return onEvents(session, playTick, s.on, s.play)
}

// onEvents hands on what the core says and calls tick between, both from this goroutine, until the core
// is lost.
func onEvents(session *plugin.Session, every time.Duration, on func(*plugin.Event) error, tick func() error) error {
	events, over := make(chan *plugin.Event), make(chan error, 1)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go func() {
		for {
			event, err := session.Next(ctx)
			if err != nil {
				over <- err
				return
			}
			select {
			case events <- event:
			case <-ctx.Done():
				return
			}
		}
	}()
	ticker := time.NewTicker(every)
	defer ticker.Stop()
	for {
		var err error
		select {
		case err = <-over:
		case event := <-events:
			err = on(event)
		case <-ticker.C:
			err = tick()
		}
		if err != nil {
			return err
		}
	}
}

func (s *speaker) on(event *plugin.Event) error {
	switch {
	case event.Halt != nil:
		for len(s.plays) > 0 {
			if err := s.end(0, cancelled(corev1alpha1.EndReason_END_REASON_HALT)); err != nil {
				return err
			}
		}
		return s.session.HaltDone(event.Halt.GetEpoch())
	case event.Release != nil:
		return s.session.HaltDone(event.Release.GetEpoch())
	case event.Action != nil:
		return s.open(event.Action)
	case event.Piece != nil:
		return s.take(event.Piece)
	case event.Cut != nil:
		return s.stop(event.Cut.RepeatKey, event.Cut.Sending, event.Cut.End)
	}
	if cancel := event.Message.GetCancelSending(); cancel != nil {
		reason := corev1alpha1.EndReason_END_REASON_CANCEL
		if cancel.GetHalt() {
			reason = corev1alpha1.EndReason_END_REASON_HALT
		}
		return s.stop(cancel.GetRepeatKey(), cancel.GetSending(), cancelled(reason))
	}
	return answerForgetful(s.session, event.Message)
}

func cancelled(reason corev1alpha1.EndReason) *corev1alpha1.End {
	return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_CANCELLED, Reason: reason}
}

func (s *speaker) open(action *receive.Action) error {
	arguments := &speakerv1alpha1.Play{}
	if err := proto.Unmarshal(action.Arguments, arguments); err != nil {
		return err
	}
	s.plays = append(s.plays, &play{key: action.RepeatKey, sending: action.Sending})
	if proto.Equal(arguments.GetFormat(), playFormat) {
		return nil
	}
	detail, err := proto.Marshal(&speakerv1alpha1.PlayFailure{Reason: speakerv1alpha1.PlayFailureReason_PLAY_FAILURE_REASON_FORMAT})
	if err != nil {
		return err
	}
	return s.end(len(s.plays)-1, &corev1alpha1.End{
		Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_KIND, Detail: detail,
	})
}

func (s *speaker) take(piece *receive.Piece) error {
	at := s.find(piece.RepeatKey, piece.Sending)
	if at < 0 {
		return nil
	}
	sound := &speakerv1alpha1.Sound{}
	if err := proto.Unmarshal(piece.Data, sound); err != nil {
		return err
	}
	if uint64(len(sound.GetSamples())) != 2*(piece.NextPosition-piece.Position) {
		return s.end(at, &corev1alpha1.End{
			Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_INVALID,
			Message: "the piece has another number of samples than its positions say",
		})
	}
	s.plays[at].waits = append(s.plays[at].waits, sound.GetSamples()...)
	s.plays[at].whole = piece.Last
	return nil
}

func (s *speaker) find(key string, sending uint32) int {
	return slices.IndexFunc(s.plays, func(p *play) bool { return p.key == key && p.sending == sending })
}

// stop stops a play where it is. Of one that has ended there is nothing to stop.
func (s *speaker) stop(key string, sending uint32, end *corev1alpha1.End) error {
	if at := s.find(key, sending); at >= 0 {
		return s.end(at, end)
	}
	return nil
}

func (s *speaker) end(at int, end *corev1alpha1.End) error {
	over := s.plays[at]
	s.plays = slices.Delete(s.plays, at, at+1)
	end.Position = proto.Uint64(over.heard)
	return s.session.Report(&pluginv1alpha1.ActionReport{
		RepeatKey: over.key, Sending: over.sending, Report: &pluginv1alpha1.ActionReport_Ended{Ended: end},
	})
}

// play lets be heard what the time since the last call has room for.
func (s *speaker) play() error {
	now := time.Now()
	room := int(now.Sub(s.until)*time.Duration(playFormat.GetRate())/time.Second) * 2
	s.until = now
	if len(s.plays) == 0 {
		return nil
	}
	p := s.plays[0]
	bytes := min(room, len(p.waits))
	if _, err := s.heard.Write(p.waits[:bytes]); err != nil {
		return err
	}
	p.waits = p.waits[bytes:]
	p.heard += uint64(bytes / 2)
	dry := len(p.waits) == 0
	if dry && p.whole {
		return s.end(0, &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_DONE})
	}
	if p.heard-p.told < uint64(playFormat.GetRate()/20) && (!dry || p.heard == p.told) {
		return nil
	}
	p.told = p.heard
	return s.session.Report(&pluginv1alpha1.ActionReport{
		RepeatKey: p.key, Sending: p.sending,
		Report: &pluginv1alpha1.ActionReport_Reached{Reached: &pluginv1alpha1.Reached{Position: p.heard}},
	})
}
