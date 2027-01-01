//go:build unix

// Package plugin is a plugin's side of the Plugin contract: what it inherits, hello, heartbeat, halt,
// and the receiver's check of every action and piece.
package plugin

import (
	"context"
	"errors"
	"fmt"
	"io"
	"math"
	"net"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"

	"google.golang.org/protobuf/proto"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

// Contract is the name of the contract this release speaks.
const Contract = "adam.plugin.v1alpha1"

const (
	// welcomeWithin is how long the core has for its answer to a hello.
	welcomeWithin = 30 * time.Second
	// closeWithin is how long Close waits until the core has read what was sent.
	closeWithin = time.Second
	// nextMessageWithin is how long a message that came already may take to reach Next.
	nextMessageWithin = 50 * time.Millisecond
	// mostUnconfirmed is the most actions that one HaltDone names.
	mostUnconfirmed = 64
	// mostReason is the most bytes of the reason for one of them.
	mostReason = 200
)

var (
	// ErrCoreLost is returned when the core ended or gave no sign of life in time. The plugin makes
	// its devices neutral and ends.
	ErrCoreLost = errors.New("the core is lost")
	// ErrRefused is returned when the core did not take the plugin.
	ErrRefused = errors.New("the core refused the plugin")
	// ErrBroken is returned when the core sent something that the contract does not allow there.
	ErrBroken = errors.New("the core broke the contract")
)

// Event is what the core says: one of the fields is set.
type Event struct {
	// Halt says that the body is halted. The plugin stops what its kind says and calls HaltDone. A Cut
	// for each output that flows came before.
	Halt *pluginv1alpha1.Halt
	// Release says that the holder of these devices is gone or another. Answered by HaltDone too. A
	// Cut for each of its outputs that has to stop came before.
	Release *pluginv1alpha1.Release
	// Action is an action that passed the receiver's check.
	Action *receive.Action
	// Piece is a piece that passed it, after its action and in order.
	Piece *receive.Piece
	// Cut is an output that flows, takes no more pieces and stops now.
	Cut *receive.Cut
	// Message is every other message.
	Message *pluginv1alpha1.CoreToPlugin
}

type clock struct {
	toldNs int64
	at     time.Time
}

// Session is a plugin's side of the two sockets. Next is for one goroutine; the methods that send may
// be called from any.
type Session struct {
	welcome  *pluginv1alpha1.Welcome
	clock    atomic.Pointer[clock]
	lastPing time.Time

	main     net.Conn
	sendHalt sync.Mutex
	halt     net.Conn

	messages *incoming
	halts    *halts
	// pending is taken from the core and not looked at yet. Room for its answer is kept.
	pending *pluginv1alpha1.CoreToPlugin
	// ready is what one message said and Next has not returned yet.
	ready  []*Event
	outbox *outbox
	closed chan struct{}
	close  sync.Once

	receiver *receive.Receiver
	kinds    map[string]*kind.Package
}

// incoming is what the main socket brings. err is why it ended, and is set before messages is closed.
type incoming struct {
	messages chan *pluginv1alpha1.CoreToPlugin
	err      error
}

func coreLost(why error) error {
	if errors.Is(why, io.EOF) {
		return ErrCoreLost
	}
	return fmt.Errorf("%w: %w", ErrCoreLost, why)
}

// Open says hello and waits for the welcome, at most 30 s. It sets hello's contract and kinds. The
// halt socket is one of the system, as Inherit gives it.
func Open(mainSocket, haltSocket net.Conn, hello *pluginv1alpha1.Hello, kinds map[string]*kind.Package) (*Session, error) {
	hello.Contract = Contract
	hello.Kinds = nil
	for _, k := range kinds {
		hello.Kinds = append(hello.Kinds, k.Version)
	}
	halts, err := newHalts(haltSocket)
	if err != nil {
		return nil, err
	}
	s := &Session{
		main: mainSocket, halt: haltSocket, kinds: kinds,
		messages: &incoming{messages: make(chan *pluginv1alpha1.CoreToPlugin)},
		halts:    halts,
		outbox:   newOutbox(),
		closed:   make(chan struct{}),
	}
	if err := mainSocket.SetReadDeadline(time.Now().Add(welcomeWithin)); err != nil {
		return nil, fmt.Errorf("%w: %w", ErrCoreLost, err)
	}
	if err := writeWithin(mainSocket, &pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_Hello{Hello: hello}}, welcomeWithin); err != nil {
		return nil, err
	}
	first := &pluginv1alpha1.CoreToPlugin{}
	if err := frame.Read(mainSocket, first); err != nil {
		return nil, fmt.Errorf("%w: %w", ErrCoreLost, err)
	}
	if refused := first.GetHelloRefused(); refused != nil {
		return nil, fmt.Errorf("%w: %s", ErrRefused, refused.GetReason())
	}
	if s.welcome = first.GetWelcome(); s.welcome == nil {
		return nil, fmt.Errorf("%w: the first message is not a welcome", ErrBroken)
	}
	if err := mainSocket.SetReadDeadline(time.Time{}); err != nil {
		return nil, fmt.Errorf("%w: %w", ErrCoreLost, err)
	}
	s.clock.Store(&clock{toldNs: s.welcome.GetNowNs(), at: time.Now()})
	s.lastPing = time.Now()
	s.receiver = receive.New(s.welcome.GetRunId())
	go s.outbox.write(mainSocket, s.lostAfter())
	go s.messages.read(mainSocket, s.closed)
	go s.halts.wait(s.closed)
	return s, nil
}

func (in *incoming) read(from io.Reader, closed <-chan struct{}) {
	defer close(in.messages)
	for {
		message := &pluginv1alpha1.CoreToPlugin{}
		if in.err = frame.Read(from, message); in.err != nil {
			return
		}
		select {
		case in.messages <- message:
		case <-closed:
			in.err = net.ErrClosed
			return
		}
	}
}

// Close sends what waits, for at most a second, and closes the sockets.
func (s *Session) Close() error {
	var err error
	s.close.Do(func() {
		close(s.outbox.closing)
		select {
		case <-s.outbox.written:
		case <-time.After(closeWithin):
		}
		close(s.closed)
		err = errors.Join(s.main.Close(), s.halt.Close())
	})
	return err
}

func (s *Session) lostAfter() time.Duration {
	return time.Duration(s.welcome.GetLostAfterMs()) * time.Millisecond
}

// Welcome returns what the core said first.
func (s *Session) Welcome() *pluginv1alpha1.Welcome { return s.welcome }

// NowNs returns the body's clock.
func (s *Session) NowNs() int64 {
	c := s.clock.Load()
	since := time.Since(c.at).Nanoseconds()
	if c.toldNs > math.MaxInt64-since {
		return math.MaxInt64
	}
	return c.toldNs + since
}

// hearClock takes the time the core told. One that was told late is in the past, so the clock never
// goes back.
func (s *Session) hearClock(toldNs int64) {
	s.clock.Store(&clock{toldNs: max(toldNs, s.NowNs()), at: time.Now()})
}

// Kind returns the version of a kind, as a registration states it, or nil.
func (s *Session) Kind(name string) *corev1alpha1.KindVersion {
	if k, ok := s.kinds[name]; ok {
		return k.Version
	}
	return nil
}

// Send sends one message to the core. It waits while many wait before it, and fails when the core has
// read nothing for as long as makes it lost. No halt is seen in the meantime, so a plugin that sends
// much does it in another goroutine than Next. Close sends what still waits.
func (s *Session) Send(message *pluginv1alpha1.PluginToCore) error {
	if proto.Size(message) > frame.MaxSize {
		return frame.ErrTooLong
	}
	select {
	case <-s.outbox.closing:
		return fmt.Errorf("%w: the session is closed", ErrCoreLost)
	case <-s.outbox.written:
		return ErrCoreLost
	default:
	}
	select {
	case s.outbox.room <- struct{}{}:
	case <-s.outbox.written:
		return ErrCoreLost
	}
	s.outbox.put(message)
	return nil
}

// Report sends a report about one sending of an action.
func (s *Session) Report(report *pluginv1alpha1.ActionReport) error {
	return s.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionReport{ActionReport: report}})
}

// Register registers a unit. The answer comes as an Event with a Message.
func (s *Session) Register(unit *pluginv1alpha1.RegisterUnit) error {
	return s.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_RegisterUnit{RegisterUnit: unit}})
}

// Outdate says that from now on no action holds that was decided from what this device showed so far. The
// next event of it has a higher generation.
func (s *Session) Outdate(deviceNumber uint64) { s.outbox.outdate(deviceNumber) }

// Taken says that a person has these devices from now on, or has let go of them. While one has them every
// action on them is refused.
func (s *Session) Taken(byAPerson bool, deviceNumbers ...uint64) {
	s.outbox.take(byAPerson, deviceNumbers)
}

// HaltDone says that every action of the devices has stopped, except for those that are not confirmed
// to have. A reason is cut to 200 bytes. The core stops a plugin that names an action it was not given.
func (s *Session) HaltDone(epoch uint64, unconfirmed ...*corev1alpha1.UnconfirmedStop) error {
	done := &pluginv1alpha1.HaltDone{Epoch: epoch, MoreUnconfirmed: len(unconfirmed) > mostUnconfirmed}
	for _, stop := range unconfirmed[:min(len(unconfirmed), mostUnconfirmed)] {
		done.Unconfirmed = append(done.Unconfirmed, &corev1alpha1.UnconfirmedStop{RepeatKey: stop.GetRepeatKey(), Reason: cut(stop.GetReason(), mostReason)})
	}
	return s.onHaltSocket(&pluginv1alpha1.HaltToCore{Message: &pluginv1alpha1.HaltToCore_HaltDone{HaltDone: done}})
}

// cut returns at most the first most bytes of text, and no half of a character.
func cut(text string, most int) string {
	if len(text) <= most {
		return text
	}
	for most > 0 && !utf8.RuneStart(text[most]) {
		most--
	}
	return text[:most]
}

// RequestHalt halts the body, where the spec lets this plugin.
func (s *Session) RequestHalt(reason string) error {
	return s.onHaltSocket(&pluginv1alpha1.HaltToCore{Message: &pluginv1alpha1.HaltToCore_RequestHalt{RequestHalt: &pluginv1alpha1.RequestHalt{Reason: reason}}})
}

func (s *Session) onHaltSocket(message *pluginv1alpha1.HaltToCore) error {
	s.sendHalt.Lock()
	defer s.sendHalt.Unlock()
	return writeWithin(s.halt, message, s.lostAfter())
}

// Next returns the next thing the core says, a halt before all else. It answers pings and the actions
// that do not pass the check by itself, so the plugin calls it in the loop that does its work.
func (s *Session) Next(ctx context.Context) (*Event, error) {
	for {
		event, err := s.step(ctx)
		if event != nil || err != nil {
			return event, err
		}
	}
}

// step takes one thing the core says, or keeps it for the next step. It returns nothing for what the
// session answers by itself.
func (s *Session) step(ctx context.Context) (*Event, error) {
	if len(s.ready) > 0 {
		event := s.ready[0]
		s.ready = s.ready[1:]
		return event, nil
	}
	// Before every message, so that no action is handed out once a halt came.
	if halt, err := s.halts.take(); halt != nil || err != nil {
		return s.onHalt(halt), err
	}
	if message := s.pending; message != nil {
		s.pending = nil
		return s.onMessage(message)
	}
	// What came while the plugin was at work is looked at before the core is taken for lost.
	lost := time.NewTimer(max(time.Until(s.lastPing.Add(s.lostAfter())), nextMessageWithin))
	defer lost.Stop()
	// Room for the answer first, so that a core that does not read holds up no halt.
	select {
	case <-s.halts.ready:
		return nil, nil
	case s.outbox.room <- struct{}{}:
	case <-s.outbox.written:
		return nil, ErrCoreLost
	case <-lost.C:
		return nil, ErrCoreLost
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	select {
	case <-s.halts.ready:
		<-s.outbox.room
		return nil, nil
	case message, ok := <-s.messages.messages:
		if !ok {
			<-s.outbox.room
			return nil, coreLost(s.messages.err)
		}
		// Not looked at yet, since a halt may have come in the meantime.
		s.pending = message
		return nil, nil
	case <-lost.C:
		<-s.outbox.room
		return nil, ErrCoreLost
	case <-ctx.Done():
		<-s.outbox.room
		return nil, ctx.Err()
	}
}

func (s *Session) onHalt(message *pluginv1alpha1.HaltToPlugin) *Event {
	s.noteSaid()
	if halt := message.GetHalt(); halt != nil {
		s.readyAfter(s.receiver.Halt(halt.GetEpoch()), &Event{Halt: halt})
		return nil
	}
	if release := message.GetRelease(); release != nil {
		s.readyAfter(s.receiver.Release(release), &Event{Release: release})
		return nil
	}
	if cutOff := message.GetCutOff(); cutOff != nil {
		// Of an action that has not come, or has ended, there is nothing to stop now.
		if cut := s.receiver.CutOff(cutOff.GetRepeatKey(), cutOff.GetSending()); cut != nil {
			return &Event{Cut: cut}
		}
	}
	return nil
}

// readyAfter has Next return the cuts, and then the event.
func (s *Session) readyAfter(cuts []*receive.Cut, event *Event) {
	for _, cut := range cuts {
		s.ready = append(s.ready, &Event{Cut: cut})
	}
	s.ready = append(s.ready, event)
}

// noteSaid tells the receiver what the plugin said since: which units it withdrew, how far its outputs
// got and what has ended.
func (s *Session) noteSaid() {
	said := s.outbox.takeSaid()
	s.receiver.Remove(said.dead...)
	for sending, position := range said.reached {
		s.receiver.Reached(sending.repeatKey, sending.number, position)
	}
	for _, ended := range said.ended {
		s.receiver.Ended(ended.repeatKey, ended.number)
	}
	seen, taken := s.outbox.present()
	for number, of := range seen {
		s.receiver.Holds(number, of.since, of.last)
	}
	s.receiver.Taken(taken...)
}

// onMessage looks at a message for whose answer room is kept.
func (s *Session) onMessage(message *pluginv1alpha1.CoreToPlugin) (*Event, error) {
	event, answer, err := s.look(message)
	if answer == nil {
		<-s.outbox.room
		return event, err
	}
	s.outbox.put(answer)
	return nil, nil
}

func (s *Session) look(message *pluginv1alpha1.CoreToPlugin) (*Event, *pluginv1alpha1.PluginToCore, error) {
	switch m := message.GetMessage().(type) {
	case nil:
		return nil, nil, nil
	case *pluginv1alpha1.CoreToPlugin_Ping:
		s.hearClock(m.Ping.GetNowNs())
		s.lastPing = time.Now()
		return nil, &pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_Pong{Pong: &pluginv1alpha1.Pong{Number: m.Ping.GetNumber()}}}, nil
	case *pluginv1alpha1.CoreToPlugin_Act:
		s.noteSaid()
		action, report := s.receiver.Check(m.Act, s.NowNs())
		if report != nil {
			return nil, &pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionReport{ActionReport: report}}, nil
		}
		return &Event{Action: action}, nil, nil
	case *pluginv1alpha1.CoreToPlugin_TakePiece:
		s.noteSaid()
		piece, cut := s.receiver.CheckPiece(m.TakePiece)
		if piece == nil && cut == nil {
			return nil, nil, nil
		}
		return &Event{Piece: piece, Cut: cut}, nil, nil
	case *pluginv1alpha1.CoreToPlugin_CancelSending:
		// The connection stops the output as it stops any action.
		s.receiver.Cancelled(m.CancelSending.GetRepeatKey(), m.CancelSending.GetSending())
	case *pluginv1alpha1.CoreToPlugin_ForgetActions:
		s.receiver.Forget(m.ForgetActions.GetRepeatKeys()...)
	case *pluginv1alpha1.CoreToPlugin_EraseActions:
		s.noteSaid()
		s.readyAfter(s.receiver.Erase(m.EraseActions.GetKeyPrefix()), &Event{Message: message})
		return nil, nil, nil
	case *pluginv1alpha1.CoreToPlugin_UnitRegistered:
		if err := s.onRegistered(m.UnitRegistered); err != nil {
			return nil, nil, err
		}
	case *pluginv1alpha1.CoreToPlugin_UnitRefused:
		s.outbox.answered(m.UnitRefused.GetUnit())
	case *pluginv1alpha1.CoreToPlugin_UnitTakenOut:
		s.receiver.Remove(s.outbox.setNumbers(m.UnitTakenOut.GetUnit(), nil)...)
	}
	return &Event{Message: message}, nil, nil
}

func (s *Session) onRegistered(registered *pluginv1alpha1.UnitRegistered) error {
	unit, numbers := registered.GetUnit(), registered.GetDeviceNumbers()
	offer := s.outbox.answered(unit)
	if offer == nil {
		return fmt.Errorf("%w: %s was not offered", ErrBroken, unit)
	}
	if len(offer.devices) != len(numbers) {
		return fmt.Errorf("%w: not one number for each device of %s", ErrBroken, unit)
	}
	if offer.withdrawn {
		numbers = nil
	}
	s.receiver.Remove(s.outbox.setNumbers(unit, numbers)...)
	if offer.withdrawn {
		return nil
	}
	for i, device := range offer.devices {
		k, ok := s.kinds[device.GetKind().GetName()]
		if !ok {
			return fmt.Errorf("%w: a kind that the plugin does not know: %s", ErrBroken, device.GetKind().GetName())
		}
		s.receiver.Add(numbers[i], device.GetName(), k, registered.GetEpoch())
		for j, other := range offer.devices {
			if other.GetName() == device.GetSeenOn() {
				s.receiver.SeenOn(numbers[i], numbers[j])
			}
		}
	}
	return nil
}
