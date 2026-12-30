package voice

import (
	"context"
	"fmt"
	"slices"
	"time"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// Service is a brain that talks.
type Service interface {
	// Run talks until the core is lost or ctx ends.
	Run(ctx context.Context) error
}

type service struct {
	core   Core
	api    API
	config Config
	model  *pluginv1.Model

	events chan *plugin.Event
	lost   chan error

	prefix   string
	caughtUp bool
	halted   bool

	microphone *corev1.Device
	speaker    *corev1.Device
	// unfit is why a device that is there cannot be used.
	unfit string

	call  *call
	calls chan fromCall
	// callAt is when the API may be called again, after so many failures in a row.
	callAt   time.Time
	failures int
	failure  string
	// trouble is what a person has to look at.
	trouble string
	// held is what was heard since the API is called.
	held []byte

	// speaking says that the person talks.
	speaking bool
	// asked says that an answer was asked for and has not begun, and unwanted that it is stopped
	// when it begins.
	asked, unwanted bool
	// again says that an answer to what was heard failed and is asked for again, not before askAt.
	again bool
	askAt time.Time
	tries int
	// spokeAt is when the API said something last.
	spokeAt time.Time
	said    []*saidInput
	answers []*answer
	active  *answer

	log      log
	reported *pluginv1.BrainReport
}

// NewService returns a brain that talks.
func NewService(core Core, api API, config Config) (Service, error) {
	limits := config.Settings.GetLimits()
	if limits.GetMaxSteps() > 0 || limits.GetMaxCostMicrousd() > 0 || limits.GetMaxTimeMs() > 0 {
		return nil, ErrLimit
	}
	i := slices.IndexFunc(config.Settings.GetModels(), func(m *pluginv1.Model) bool {
		return m.GetProvider() == config.Provider
	})
	if i < 0 {
		return nil, fmt.Errorf("%w: %q", ErrModelNotListed, config.Provider)
	}
	return &service{
		core:   core,
		api:    api,
		config: config,
		model:  config.Settings.GetModels()[i],
		events: make(chan *plugin.Event),
		lost:   make(chan error, 1),
		calls:  make(chan fromCall),
	}, nil
}

func (s *service) Run(ctx context.Context) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	go s.listen(ctx)
	for {
		// One reading for both: what is not due yet when the brain goes on is what take waits for.
		now := time.Now()
		if s.caughtUp {
			if err := s.goOn(ctx, now); err != nil {
				return err
			}
		}
		if err := s.take(ctx, now); err != nil {
			return err
		}
	}
}

// listen takes what the core says. It answers a halt and a release at once: the brain has no device
// to bring to rest.
func (s *service) listen(ctx context.Context) {
	for {
		event, err := s.core.Next(ctx)
		if err == nil && event.Halt != nil {
			err = s.core.HaltDone(event.Halt.GetEpoch())
		}
		if err == nil && event.Release != nil {
			err = s.core.HaltDone(event.Release.GetEpoch())
		}
		if err != nil {
			s.lost <- err
			return
		}
		select {
		case s.events <- event:
		case <-ctx.Done():
			return
		}
	}
}

// take waits for one thing and takes it in.
func (s *service) take(ctx context.Context, now time.Time) error {
	var timer <-chan time.Time
	if next := s.wakeAt(now); !next.IsZero() {
		timer = time.After(time.Until(next))
	}
	select {
	case event := <-s.events:
		return s.onCore(event)
	case from := <-s.calls:
		return s.onCall(from)
	case err := <-s.lost:
		return fmt.Errorf("the session with the core: %w", err)
	case <-timer:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

// wakeAt is when after now there is something to do though nothing came, or zero.
func (s *service) wakeAt(now time.Time) time.Time {
	var next time.Time
	soonest := func(at time.Time) {
		if at.After(now) && (next.IsZero() || at.Before(next)) {
			next = at
		}
	}
	soonest(s.callAt)
	soonest(s.askAt)
	soonest(s.log.againAt)
	if s.asked || s.active != nil {
		soonest(s.spokeAt.Add(silence))
	}
	return next
}

// goOn does what the last thing that came calls for.
func (s *service) goOn(ctx context.Context, now time.Time) error {
	if (s.asked || s.active != nil) && now.Sub(s.spokeAt) >= silence {
		if err := s.callLost(&Failure{Kind: FailureRetry, Reason: "the API gives no answer"}); err != nil {
			return err
		}
	}
	s.finish()
	if s.wantsCall() && s.call == nil && !now.Before(s.callAt) {
		s.open(ctx)
	}
	if err := s.ask(now); err != nil {
		return err
	}
	if err := s.writeLog(now); err != nil {
		return err
	}
	return s.report()
}

// quiet says that the brain neither hears nor speaks.
func (s *service) quiet() bool { return s.halted || s.log.full }

func (s *service) onCore(event *plugin.Event) error {
	if event.Halt != nil {
		s.halted = true
		return s.fallSilent()
	}
	switch m := event.Message.GetMessage().(type) {
	case *pluginv1.CoreToPlugin_BrainStart:
		s.prefix = m.BrainStart.GetKeyPrefix()
		s.log.next = m.BrainStart.GetNextRecord()
	case *pluginv1.CoreToPlugin_StateSnapshot:
		return s.log.load(m.StateSnapshot.GetPart())
	case *pluginv1.CoreToPlugin_StateRecord:
		return s.log.load(m.StateRecord.GetPart())
	case *pluginv1.CoreToPlugin_BodyState:
		s.halted = m.BodyState.GetHalted()
	case *pluginv1.CoreToPlugin_DeviceList:
		return s.onDevices(m.DeviceList.GetDevices())
	case *pluginv1.CoreToPlugin_StreamEvent:
		return s.onStream(m.StreamEvent)
	case *pluginv1.CoreToPlugin_Input:
		return s.onInput(m.Input)
	case *pluginv1.CoreToPlugin_CaughtUp:
		s.caughtUp = true
		if s.log.use != nil {
			return s.reportUse(s.log.use)
		}
	case *pluginv1.CoreToPlugin_OutputReached:
		return s.onReached(m.OutputReached)
	case *pluginv1.CoreToPlugin_PieceRefused:
		return s.onPieceRefused(m.PieceRefused)
	case *pluginv1.CoreToPlugin_ActionRefused:
		s.config.Log.Warn("an answer cannot be played", "why", m.ActionRefused.GetRefusal())
		return s.onPlayed(m.ActionRefused.GetRepeatKey(), corev1.Outcome_OUTCOME_FAILED, 0)
	case *pluginv1.CoreToPlugin_ActionEnd:
		return s.onEnd(m.ActionEnd.GetRepeatKey(), m.ActionEnd.GetEnd())
	case *pluginv1.CoreToPlugin_ActionState:
		key := m.ActionState.GetRepeatKey()
		if end := m.ActionState.GetEnded(); end != nil {
			return s.onEnd(key, end)
		}
		if m.ActionState.GetNotStarted() != nil {
			s.log.settled = append(s.log.settled, key)
			return s.onPlayed(key, corev1.Outcome_OUTCOME_FAILED, 0)
		}
	case *pluginv1.CoreToPlugin_StateStored:
		return s.onStored()
	case *pluginv1.CoreToPlugin_StateRefused:
		return s.onStateRefused(m.StateRefused)
	}
	return nil
}

func (s *service) send(message *pluginv1.PluginToCore) error {
	if err := s.core.Send(message); err != nil {
		return fmt.Errorf("send to the core: %w", err)
	}
	return nil
}

// report tells the host what the brain does, when that changed.
func (s *service) report() error {
	report := s.activity()
	if s.reported != nil && s.reported.GetActivity() == report.GetActivity() &&
		s.reported.GetMessage() == report.GetMessage() && s.reported.GetNoWork() == report.GetNoWork() {
		return nil
	}
	s.reported = report
	return s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_BrainReport{BrainReport: report}})
}

func (s *service) activity() *pluginv1.BrainReport {
	busy := s.asked || s.speaking || s.again || len(s.said) > 0 || len(s.answers) > 0
	stuck := s.trouble
	if stuck == "" {
		stuck = s.unfit
	}
	if stuck == "" && s.speaker == nil && len(s.said) > 0 {
		stuck = "there is no speaker to answer with"
	}
	switch {
	case s.log.full:
		return &pluginv1.BrainReport{Activity: corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_DISK, Message: "the state cannot be written"}
	case stuck != "":
		return &pluginv1.BrainReport{Activity: corev1.BrainActivity_BRAIN_ACTIVITY_STUCK, Message: stuck, NoWork: !busy}
	case s.wantsCall() && s.failures > 0 && !s.talking():
		return &pluginv1.BrainReport{Activity: corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_MODEL, Message: s.failure}
	case busy:
		return &pluginv1.BrainReport{Activity: corev1.BrainActivity_BRAIN_ACTIVITY_WORKING}
	}
	return &pluginv1.BrainReport{Activity: corev1.BrainActivity_BRAIN_ACTIVITY_IDLE}
}
