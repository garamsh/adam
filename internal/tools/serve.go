package tools

import (
	"context"
	"log/slog"
	"maps"
	"slices"
	"strings"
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

// outgoing is one thing that is to be told to the core.
type outgoing struct {
	// slot: what is queued under it is replaced, so that a core that does not read is told only the
	// latest. Empty: nothing replaces it.
	slot string
	send func() error
}

// The slots of the queue.
const (
	listSlot  = "list"
	reachSlot = "reach"
)

// call is what is kept of one sending: the way to stop it while it runs, and its end afterwards.
type call struct {
	cancel context.CancelCauseFunc
	end    *corev1alpha1.End
	// over is closed when the call has ended.
	over chan struct{}
	// forgotten says that the core let go of the key while the call ran. It goes when it ends.
	forgotten bool
}

type connection struct {
	core    Core
	unit    Unit
	service Service
	logger  *slog.Logger
	calls   sync.WaitGroup
	// queued receives when something was added to outbox.
	queued chan struct{}
	// sequence is of the sending goroutine alone.
	sequence uint64

	mu sync.Mutex
	// What is to be told to the core, in order. Sending may wait for as long as the core does not
	// read, so it is done by one goroutine that holds no lock, and never by the one that reads.
	outbox []outgoing
	// What the server is.
	reachable bool
	server    string
	list      *toolsv1alpha1.ToolList
	// What the core knows. number is 0 until the core has given the device one.
	// registering: the registration is queued or being sent. offered: it was sent. takenOut counts
	// UnitTakenOut, so that a sending from before one does not count after it.
	registering, offered bool
	takenOut             uint64
	number               uint64
	// Every sending that came, so that none of them is carried out twice and each end can be told
	// again. They go with ForgetActions.
	sendings map[sending]*call
}

// Serve registers the server of service as one device and does what the core says, until ctx ends or
// the core is lost. The unit is registered when the server is first reached.
func Serve(ctx context.Context, core Core, unit Unit, service Service, logger *slog.Logger) error {
	if unit.CallTimeout <= 0 {
		unit.CallTimeout = DefaultCallTimeout
	}
	c := &connection{
		core: core, unit: unit, service: service, logger: logger,
		sendings: map[sending]*call{},
		queued:   make(chan struct{}, 1),
	}
	stop, sent := make(chan struct{}), make(chan struct{})
	// The log's context is the caller's, which outlives the one that is cancelled below.
	go func(ctx context.Context) {
		defer close(sent)
		c.sendQueued(ctx, stop)
	}(ctx)
	ctx, cancel := context.WithCancel(ctx)
	watched := make(chan struct{})
	go func() {
		defer close(watched)
		service.Watch(ctx, c.update)
	}()
	defer func() {
		cancel()
		<-watched
		c.calls.Wait()
		close(stop)
		<-sent
	}()

	for {
		event, err := core.Next(ctx)
		if err != nil {
			return err
		}
		switch {
		case event.Halt != nil:
			err = core.HaltDone(event.Halt.GetEpoch(), c.halt()...)
		case event.Release != nil:
			// A call that runs goes on. One that was sent before the release is not started, which
			// the SDK sees to.
			err = core.HaltDone(event.Release.GetEpoch())
		case event.Action != nil:
			c.act(ctx, event.Action)
		default:
			c.message(ctx, event.Message)
		}
		if err != nil {
			return err
		}
	}
}

// queue adds to what is to be told to the core. c.mu is held.
func (c *connection) queue(slot string, send func() error) {
	if slot != "" {
		c.outbox = slices.DeleteFunc(c.outbox, func(o outgoing) bool { return o.slot == slot })
	}
	c.outbox = append(c.outbox, outgoing{slot, send})
	select {
	case c.queued <- struct{}{}:
	default:
	}
}

// sendQueued tells the core what is queued, until stop is closed and nothing is left.
func (c *connection) sendQueued(ctx context.Context, stop <-chan struct{}) {
	for stopped := false; ; {
		c.mu.Lock()
		var next func() error
		if len(c.outbox) > 0 {
			next = c.outbox[0].send
			c.outbox = slices.Delete(c.outbox, 0, 1)
		}
		c.mu.Unlock()
		switch {
		case next != nil:
			// A core that is gone is seen by Next.
			if err := next(); err != nil {
				c.logger.WarnContext(ctx, "the core was not told", "error", err)
			}
		case stopped:
			return
		default:
			select {
			case <-c.queued:
			case <-stop:
				stopped = true
			}
		}
	}
}

func (c *connection) tell(slot string, message *pluginv1alpha1.PluginToCore) {
	c.queue(slot, func() error { return c.core.Send(message) })
}

// update is told by Watch what became of the server.
func (c *connection) update(update Update) {
	c.mu.Lock()
	defer c.mu.Unlock()
	was := c.reachable
	c.reachable = update.Reachable
	exists := c.registering || c.offered
	if !update.Reachable {
		if was && exists {
			c.reach(false)
		}
		return
	}
	c.server, c.list = update.Server, update.List
	switch {
	case !exists:
		c.register()
	case !was:
		c.reach(true)
		c.publish()
	default:
		c.publish()
	}
}

// register queues the registration. c.mu is held.
func (c *connection) register() {
	server, takenOut := c.server, c.takenOut
	c.registering = true
	c.queue("", func() error {
		values, err := proto.Marshal(&toolsv1alpha1.Values{Server: server, CallTimeoutMs: uint64(c.unit.CallTimeout.Milliseconds())})
		if err == nil {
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
		}
		c.mu.Lock()
		defer c.mu.Unlock()
		if takenOut == c.takenOut {
			// A registration that was not sent is made again at the server's next update.
			c.registering, c.offered = false, err == nil
		}
		return err
	})
}

// reach queues whether the unit is reached. c.mu is held.
func (c *connection) reach(reachable bool) {
	c.tell(reachSlot, &pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_UnitReach{
		UnitReach: &pluginv1alpha1.UnitReach{Unit: c.unit.Name, Reachable: reachable},
	}})
}

// publish queues the list, once the device has a number. c.mu is held.
func (c *connection) publish() {
	if c.number == 0 || c.list == nil {
		return
	}
	number, list, happened := c.number, c.list, c.core.NowNs()
	c.queue(listSlot, func() error {
		data, err := proto.Marshal(list)
		if err != nil {
			return err
		}
		c.sequence++
		return c.core.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_StreamPiece{
			StreamPiece: &pluginv1alpha1.StreamPiece{Event: &corev1alpha1.StreamEvent{
				DeviceNumber: number,
				Stream:       stream,
				Sequence:     c.sequence,
				HappenedNs:   happened,
				Data:         data,
			}},
		}})
	})
}

// act starts the call of an action that passed the receiver's check. A call that runs does not hold up
// the next one.
func (c *connection) act(ctx context.Context, action *receive.Action) {
	asked := &toolsv1alpha1.Call{}
	unread := proto.Unmarshal(action.Arguments, asked)
	key := sending{action.RepeatKey, action.Sending}

	c.mu.Lock()
	defer c.mu.Unlock()
	if _, came := c.sendings[key]; came {
		return
	}
	if unread != nil {
		end := &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_INVALID, Message: "the arguments cannot be read"}
		c.sendings[key] = &call{end: end}
		c.report(key, end)
		return
	}
	calling, cancel := context.WithCancelCause(ctx)
	kept := &call{cancel: cancel, over: make(chan struct{})}
	c.sendings[key] = kept
	c.calls.Go(func() {
		defer close(kept.over)
		defer cancel(nil)
		end := c.service.Call(calling, asked)
		c.mu.Lock()
		defer c.mu.Unlock()
		if kept.forgotten {
			delete(c.sendings, key)
			return
		}
		c.report(key, end)
		kept.end = end
	})
}

// report queues how a sending ended, as of now. c.mu is held.
func (c *connection) report(key sending, end *corev1alpha1.End) {
	end.EndedNs = c.core.NowNs()
	report := &pluginv1alpha1.ActionReport{
		RepeatKey: key.key, Sending: key.number,
		Report: &pluginv1alpha1.ActionReport_Ended{Ended: end},
	}
	c.queue("", func() error { return c.core.Report(report) })
}

// halt breaks off all calls and names those that the core knows. Their ends are reported by the calls
// themselves.
func (c *connection) halt() []*corev1alpha1.UnconfirmedStop {
	c.mu.Lock()
	defer c.mu.Unlock()
	var broken []*corev1alpha1.UnconfirmedStop
	for key, kept := range c.sendings {
		if kept.end == nil {
			kept.cancel(ErrHalted)
			if kept.forgotten {
				continue
			}
			broken = append(broken, &corev1alpha1.UnconfirmedStop{RepeatKey: key.key, Reason: "the server was told to cancel the call"})
		}
	}
	return broken
}

// message does what a message other than an action asks.
func (c *connection) message(ctx context.Context, message *pluginv1alpha1.CoreToPlugin) {
	c.mu.Lock()
	defer c.mu.Unlock()
	switch m := message.GetMessage().(type) {
	case *pluginv1alpha1.CoreToPlugin_UnitRegistered:
		// The SDK has seen that there is one number for the one device.
		c.number = m.UnitRegistered.GetDeviceNumbers()[0]
		if !c.reachable {
			c.reach(false)
		}
		c.publish()
	case *pluginv1alpha1.CoreToPlugin_UnitRefused:
		c.logger.ErrorContext(ctx, "the core refused the unit",
			"refusal", m.UnitRefused.GetRefusal(), "reason", m.UnitRefused.GetReason())
	case *pluginv1alpha1.CoreToPlugin_UnitTakenOut:
		c.takenOut++
		c.registering, c.offered, c.number = false, false, 0
		if c.reachable {
			c.register()
		}
	case *pluginv1alpha1.CoreToPlugin_AskOpen:
		for _, open := range m.AskOpen.GetSendings() {
			c.answer(sending{open.GetRepeatKey(), open.GetSending()})
		}
	case *pluginv1alpha1.CoreToPlugin_CancelSending:
		kept := c.sendings[sending{m.CancelSending.GetRepeatKey(), m.CancelSending.GetSending()}]
		if kept == nil || kept.end != nil {
			break
		}
		cause := ErrCancelled
		if m.CancelSending.GetHalt() {
			cause = ErrHalted
		}
		kept.cancel(cause)
	case *pluginv1alpha1.CoreToPlugin_ForgetActions:
		c.forget(m.ForgetActions)
	case *pluginv1alpha1.CoreToPlugin_EraseActions:
		c.erase(m.EraseActions)
	}
}

// answer says what is known of an open sending. Nothing is kept across a start of the plugin, so a
// sending from before it is unknown. c.mu is held.
func (c *connection) answer(key sending) {
	answer := &pluginv1alpha1.OpenAnswer{RepeatKey: key.key, Sending: key.number}
	switch kept := c.sendings[key]; {
	case kept == nil:
		answer.Answer = &pluginv1alpha1.OpenAnswer_Unknown{Unknown: &pluginv1alpha1.Unknown{}}
	case kept.end == nil:
		answer.Answer = &pluginv1alpha1.OpenAnswer_Running{Running: &pluginv1alpha1.Running{}}
	default:
		answer.Answer = &pluginv1alpha1.OpenAnswer_Ended{Ended: kept.end}
	}
	c.tell("", &pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_OpenAnswer{OpenAnswer: answer}})
}

// forget lets go of what was kept of these keys. c.mu is held.
func (c *connection) forget(forget *pluginv1alpha1.ForgetActions) {
	gone := map[string]bool{}
	for _, key := range forget.GetRepeatKeys() {
		gone[key] = true
	}
	for key, kept := range c.sendings {
		switch {
		case !gone[key.key]:
		case kept.end == nil:
			// A halt still has to break it off.
			kept.forgotten = true
		default:
			delete(c.sendings, key)
		}
	}
	c.tell("", &pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsForgotten{
		ActionsForgotten: &pluginv1alpha1.ActionsForgotten{Unit: forget.GetUnit(), RepeatKeys: forget.GetRepeatKeys()},
	}})
}

// erase breaks off the calls of a conversation that was forgotten, and once they have ended lets go of
// all that was kept of it. Until then a halt names them. c.mu is held.
func (c *connection) erase(erase *pluginv1alpha1.EraseActions) {
	var running []*call
	for key, kept := range c.sendings {
		if kept.end == nil && strings.HasPrefix(key.key, erase.GetKeyPrefix()) {
			kept.cancel(ErrCancelled)
			running = append(running, kept)
		}
	}
	c.calls.Go(func() {
		for _, kept := range running {
			<-kept.over
		}
		c.mu.Lock()
		defer c.mu.Unlock()
		maps.DeleteFunc(c.sendings, func(key sending, _ *call) bool { return strings.HasPrefix(key.key, erase.GetKeyPrefix()) })
		c.tell("", &pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsErased{
			ActionsErased: &pluginv1alpha1.ActionsErased{Unit: erase.GetUnit(), KeyPrefix: erase.GetKeyPrefix()},
		}})
	})
}
