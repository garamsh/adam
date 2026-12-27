package tools

import (
	"context"
	"log/slog"
	"sync"
	"time"

	"google.golang.org/protobuf/proto"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

// Kind is the name of the kind of the device that a connection registers.
const Kind = "adam.garam.sh/tools/v1alpha1"

// stream is the kind's name for the list of tools.
const stream = "tools"

// Unit is what the connection registers for its server.
type Unit struct {
	// Name is the plugin's name in the spec. The device is `<Name>.tools`.
	Name string
	// CallTimeout is how long a call waits for its answer. 0: DefaultCallTimeout.
	CallTimeout time.Duration
}

type sending struct {
	key    string
	number uint32
}

type connection struct {
	core    Core
	unit    Unit
	service Service
	logger  *slog.Logger
	calls   sync.WaitGroup

	mu sync.Mutex
	// What the server is.
	reachable bool
	server    string
	list      *toolsv1alpha1.ToolList
	// What the core knows. number is 0 until the core has given the device one.
	offered  bool
	number   uint64
	sequence uint64
	// Every sending that came, with the way to stop it while it runs and nil afterwards, so that
	// none of them is carried out twice. They go with ForgetActions.
	sendings map[sending]context.CancelCauseFunc
}

// Serve registers the server of service as one device and does what the core says, until ctx ends or
// the core is lost. The unit is registered when the server is first reached.
func Serve(ctx context.Context, core Core, unit Unit, service Service, logger *slog.Logger) error {
	if unit.CallTimeout <= 0 {
		unit.CallTimeout = DefaultCallTimeout
	}
	c := &connection{
		core: core, unit: unit, service: service, logger: logger,
		sendings: map[sending]context.CancelCauseFunc{},
	}
	ctx, cancel := context.WithCancel(ctx)
	watched := make(chan struct{})
	go func() {
		defer close(watched)
		service.Watch(ctx, func(update Update) { c.update(ctx, update) })
	}()
	defer func() {
		cancel()
		<-watched
		c.calls.Wait()
	}()

	for {
		event, err := core.Next(ctx)
		if err != nil {
			return err
		}
		switch {
		case event.Halt != nil:
			c.halt()
			err = core.HaltDone(event.Halt.GetEpoch())
		case event.Release != nil:
			// A call that runs goes on. One that was sent before the release is not started, which
			// the SDK sees to.
			err = core.HaltDone(event.Release.GetEpoch())
		case event.Action != nil:
			err = c.act(ctx, event.Action)
		default:
			err = c.message(ctx, event.Message)
		}
		if err != nil {
			return err
		}
	}
}

// update is told by Watch what became of the server.
func (c *connection) update(ctx context.Context, update Update) {
	c.mu.Lock()
	defer c.mu.Unlock()
	was := c.reachable
	c.reachable = update.Reachable
	var err error
	switch {
	case !update.Reachable:
		if was && c.offered {
			err = c.reach(false)
		}
	default:
		c.server, c.list = update.Server, update.List
		switch {
		case !c.offered:
			err = c.register()
		case !was:
			if err = c.reach(true); err == nil {
				err = c.publish()
			}
		default:
			err = c.publish()
		}
	}
	// A core that is gone is seen by Next.
	if err != nil {
		c.logger.WarnContext(ctx, "the core was not told of the tool server", "error", err)
	}
}

// register sends the registration. c.mu is held.
func (c *connection) register() error {
	values, err := proto.Marshal(&toolsv1alpha1.Values{Server: c.server, CallTimeoutMs: uint64(c.unit.CallTimeout.Milliseconds())})
	if err != nil {
		return err
	}
	err = c.core.Register(&pluginv1alpha1.RegisterUnit{
		Unit: c.unit.Name,
		Devices: []*pluginv1alpha1.DeviceOffer{{
			Name:   c.unit.Name + ".tools",
			Kind:   c.core.Kind(Kind),
			Values: values,
			Limits: &corev1alpha1.DeviceLimits{},
		}},
		Reach: pluginv1alpha1.Reach_REACH_ELSEWHERE,
	})
	c.offered = err == nil
	return err
}

// reach tells whether the unit is reached. c.mu is held.
func (c *connection) reach(reachable bool) error {
	return c.core.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_UnitReach{
		UnitReach: &pluginv1alpha1.UnitReach{Unit: c.unit.Name, Reachable: reachable},
	}})
}

// publish sends the list, once the device has a number. c.mu is held.
func (c *connection) publish() error {
	if c.number == 0 || c.list == nil {
		return nil
	}
	data, err := proto.Marshal(c.list)
	if err != nil {
		return err
	}
	c.sequence++
	return c.core.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_StreamPiece{
		StreamPiece: &pluginv1alpha1.StreamPiece{Event: &corev1alpha1.StreamEvent{
			DeviceNumber: c.number,
			Stream:       stream,
			Sequence:     c.sequence,
			HappenedNs:   c.core.NowNs(),
			Data:         data,
		}},
	}})
}

// act starts the call of an action that passed the receiver's check. A call that runs does not hold up
// the next one.
func (c *connection) act(ctx context.Context, action *receive.Action) error {
	call := &toolsv1alpha1.Call{}
	if err := proto.Unmarshal(action.Arguments, call); err != nil {
		return c.report(sending{action.RepeatKey, action.Sending},
			&corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_INVALID, Message: "the arguments cannot be read"})
	}
	key := sending{action.RepeatKey, action.Sending}

	c.mu.Lock()
	defer c.mu.Unlock()
	if _, came := c.sendings[key]; came {
		return nil
	}
	calling, cancel := context.WithCancelCause(ctx)
	c.sendings[key] = cancel
	c.calls.Go(func() {
		defer cancel(nil)
		end := c.service.Call(calling, call)
		c.mu.Lock()
		if _, kept := c.sendings[key]; kept {
			c.sendings[key] = nil
		}
		c.mu.Unlock()
		if err := c.report(key, end); err != nil {
			c.logger.WarnContext(ctx, "the end of a call was not reported", "error", err)
		}
	})
	return nil
}

// report tells the core how a sending ended, as of now.
func (c *connection) report(key sending, end *corev1alpha1.End) error {
	end.EndedNs = c.core.NowNs()
	return c.core.Report(&pluginv1alpha1.ActionReport{
		RepeatKey: key.key, Sending: key.number,
		Report: &pluginv1alpha1.ActionReport_Ended{Ended: end},
	})
}

// halt breaks off all calls. Their ends are reported by the calls themselves.
func (c *connection) halt() {
	c.mu.Lock()
	defer c.mu.Unlock()
	for _, cancel := range c.sendings {
		if cancel != nil {
			cancel(ErrHalted)
		}
	}
}

// message does what a message other than an action asks.
func (c *connection) message(ctx context.Context, message *pluginv1alpha1.CoreToPlugin) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	switch m := message.GetMessage().(type) {
	case *pluginv1alpha1.CoreToPlugin_UnitRegistered:
		// The SDK has seen that there is one number for the one device.
		c.number = m.UnitRegistered.GetDeviceNumbers()[0]
		if !c.reachable {
			if err := c.reach(false); err != nil {
				return err
			}
		}
		return c.publish()
	case *pluginv1alpha1.CoreToPlugin_UnitRefused:
		c.logger.ErrorContext(ctx, "the core refused the unit",
			"refusal", m.UnitRefused.GetRefusal(), "reason", m.UnitRefused.GetReason())
	case *pluginv1alpha1.CoreToPlugin_UnitTakenOut:
		c.offered, c.number = false, 0
		if c.reachable {
			return c.register()
		}
	case *pluginv1alpha1.CoreToPlugin_AskOpen:
		for _, open := range m.AskOpen.GetSendings() {
			if err := c.answer(sending{open.GetRepeatKey(), open.GetSending()}); err != nil {
				return err
			}
		}
	case *pluginv1alpha1.CoreToPlugin_CancelSending:
		cancel := c.sendings[sending{m.CancelSending.GetRepeatKey(), m.CancelSending.GetSending()}]
		if cancel == nil {
			break
		}
		cause := ErrCancelled
		if m.CancelSending.GetHalt() {
			cause = ErrHalted
		}
		cancel(cause)
	case *pluginv1alpha1.CoreToPlugin_ForgetActions:
		return c.forget(m.ForgetActions)
	}
	return nil
}

// answer says what is known of an open sending. Nothing is kept across a start of the plugin, so all
// but a call that runs now is unknown. c.mu is held.
func (c *connection) answer(key sending) error {
	answer := &pluginv1alpha1.OpenAnswer{RepeatKey: key.key, Sending: key.number}
	if c.sendings[key] != nil {
		answer.Answer = &pluginv1alpha1.OpenAnswer_Running{Running: &pluginv1alpha1.Running{}}
	} else {
		answer.Answer = &pluginv1alpha1.OpenAnswer_Unknown{Unknown: &pluginv1alpha1.Unknown{}}
	}
	return c.core.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_OpenAnswer{OpenAnswer: answer}})
}

// forget lets go of what was kept of these keys. c.mu is held.
func (c *connection) forget(forget *pluginv1alpha1.ForgetActions) error {
	gone := map[string]bool{}
	for _, key := range forget.GetRepeatKeys() {
		gone[key] = true
	}
	for key, cancel := range c.sendings {
		// A call that runs is still open.
		if gone[key.key] && cancel == nil {
			delete(c.sendings, key)
		}
	}
	return c.core.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsForgotten{
		ActionsForgotten: &pluginv1alpha1.ActionsForgotten{Unit: forget.GetUnit(), RepeatKeys: forget.GetRepeatKeys()},
	}})
}
