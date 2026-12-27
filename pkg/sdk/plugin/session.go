//go:build unix

// Package plugin is a plugin's side of the Plugin contract: what it inherits, hello, heartbeat, halt,
// and the receiver's check of every action.
package plugin

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"sync"
	"sync/atomic"
	"time"

	"google.golang.org/protobuf/proto"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

// Contract is the name of the contract this release speaks.
const Contract = "adam.plugin.v1alpha1"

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
	// Halt says that the body is halted. The plugin stops what its kind says and calls HaltDone.
	Halt *pluginv1alpha1.Halt
	// Release says that the holder of these devices is gone. Answered by HaltDone too.
	Release *pluginv1alpha1.Release
	// Action is an action that passed the receiver's check.
	Action *receive.Action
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

	sendMain sync.Mutex
	main     net.Conn
	sendHalt sync.Mutex
	halt     net.Conn

	messages chan *pluginv1alpha1.CoreToPlugin
	halts    chan *pluginv1alpha1.HaltToPlugin
	closed   chan struct{}
	close    sync.Once

	receiver *receive.Receiver
	kinds    map[string]*kind.Package
	mu       sync.Mutex
	offered  map[string]*pluginv1alpha1.RegisterUnit
	numbers  map[string][]uint64
}

// Open says hello and waits for the welcome. It sets hello's contract and kinds.
func Open(mainSocket, haltSocket net.Conn, hello *pluginv1alpha1.Hello, kinds map[string]*kind.Package) (*Session, error) {
	hello.Contract = Contract
	hello.Kinds = nil
	for _, k := range kinds {
		hello.Kinds = append(hello.Kinds, k.Version)
	}
	s := &Session{
		main: mainSocket, halt: haltSocket, kinds: kinds,
		messages: make(chan *pluginv1alpha1.CoreToPlugin),
		halts:    make(chan *pluginv1alpha1.HaltToPlugin),
		closed:   make(chan struct{}),
		offered:  map[string]*pluginv1alpha1.RegisterUnit{},
		numbers:  map[string][]uint64{},
	}
	if err := s.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_Hello{Hello: hello}}); err != nil {
		return nil, err
	}
	first := &pluginv1alpha1.CoreToPlugin{}
	if err := frame.Read(mainSocket, first); err != nil {
		return nil, fmt.Errorf("%w: %v", ErrCoreLost, err)
	}
	if refused := first.GetHelloRefused(); refused != nil {
		return nil, fmt.Errorf("%w: %s", ErrRefused, refused.GetReason())
	}
	if s.welcome = first.GetWelcome(); s.welcome == nil {
		return nil, fmt.Errorf("%w: the first message is not a welcome", ErrBroken)
	}
	s.setClock(s.welcome.GetNowNs())
	s.lastPing = time.Now()
	s.receiver = receive.New(s.welcome.GetRunId())
	go pump(s, mainSocket, s.messages, func() *pluginv1alpha1.CoreToPlugin { return &pluginv1alpha1.CoreToPlugin{} })
	go pump(s, haltSocket, s.halts, func() *pluginv1alpha1.HaltToPlugin { return &pluginv1alpha1.HaltToPlugin{} })
	return s, nil
}

func pump[M interface {
	*pluginv1alpha1.CoreToPlugin | *pluginv1alpha1.HaltToPlugin
	proto.Message
}](s *Session, from io.Reader, to chan<- M, empty func() M) {
	defer close(to)
	for {
		message := empty()
		if frame.Read(from, message) != nil {
			return
		}
		select {
		case to <- message:
		case <-s.closed:
			return
		}
	}
}

// Close closes the sockets.
func (s *Session) Close() error {
	var err error
	s.close.Do(func() {
		close(s.closed)
		err = errors.Join(s.main.Close(), s.halt.Close())
	})
	return err
}

// Welcome returns what the core said first.
func (s *Session) Welcome() *pluginv1alpha1.Welcome { return s.welcome }

// NowNs returns the body's clock.
func (s *Session) NowNs() int64 {
	c := s.clock.Load()
	return c.toldNs + time.Since(c.at).Nanoseconds()
}

func (s *Session) setClock(toldNs int64) { s.clock.Store(&clock{toldNs: toldNs, at: time.Now()}) }

// Kind returns the version of a kind, as a registration states it, or nil.
func (s *Session) Kind(name string) *corev1alpha1.KindVersion {
	if k, ok := s.kinds[name]; ok {
		return k.Version
	}
	return nil
}

// Send sends one message to the core.
func (s *Session) Send(message *pluginv1alpha1.PluginToCore) error {
	s.sendMain.Lock()
	defer s.sendMain.Unlock()
	if err := frame.Write(s.main, message); err != nil {
		if errors.Is(err, frame.ErrTooLong) {
			return err
		}
		return fmt.Errorf("%w: %v", ErrCoreLost, err)
	}
	return nil
}

// Report sends a report about one sending of an action.
func (s *Session) Report(report *pluginv1alpha1.ActionReport) error {
	return s.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionReport{ActionReport: report}})
}

// Register registers a unit. The answer comes as an Event with a Message.
func (s *Session) Register(unit *pluginv1alpha1.RegisterUnit) error {
	s.mu.Lock()
	s.offered[unit.GetUnit()] = unit
	s.mu.Unlock()
	return s.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_RegisterUnit{RegisterUnit: unit}})
}

// HaltDone says that every device has been told to stop.
func (s *Session) HaltDone(epoch uint64) error {
	return s.onHaltSocket(&pluginv1alpha1.HaltToCore{Message: &pluginv1alpha1.HaltToCore_HaltDone{HaltDone: &pluginv1alpha1.HaltDone{Epoch: epoch}}})
}

// RequestHalt halts the body, where the spec lets this plugin.
func (s *Session) RequestHalt(reason string) error {
	return s.onHaltSocket(&pluginv1alpha1.HaltToCore{Message: &pluginv1alpha1.HaltToCore_RequestHalt{RequestHalt: &pluginv1alpha1.RequestHalt{Reason: reason}}})
}

func (s *Session) onHaltSocket(message *pluginv1alpha1.HaltToCore) error {
	s.sendHalt.Lock()
	defer s.sendHalt.Unlock()
	if err := frame.Write(s.halt, message); err != nil {
		return fmt.Errorf("%w: %v", ErrCoreLost, err)
	}
	return nil
}

// Next returns the next thing the core says, a halt before all else. It answers pings and the actions
// that do not pass the check by itself, so the plugin calls it in the loop that does its work.
func (s *Session) Next(ctx context.Context) (*Event, error) {
	lost := time.NewTimer(time.Until(s.lastPing.Add(time.Duration(s.welcome.GetLostAfterMs()) * time.Millisecond)))
	defer lost.Stop()
	for {
		// A select takes any of the ready cases, so the halt is looked at alone first.
		select {
		case halt, ok := <-s.halts:
			if event, err := s.onHalt(halt, ok); event != nil || err != nil {
				return event, err
			}
			continue
		default:
		}
		select {
		case halt, ok := <-s.halts:
			if event, err := s.onHalt(halt, ok); event != nil || err != nil {
				return event, err
			}
		case message, ok := <-s.messages:
			if !ok {
				return nil, ErrCoreLost
			}
			if message.GetPing() != nil {
				lost.Reset(time.Duration(s.welcome.GetLostAfterMs()) * time.Millisecond)
			}
			if event, err := s.onMessage(message); event != nil || err != nil {
				return event, err
			}
		case <-lost.C:
			return nil, ErrCoreLost
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}
}

func (s *Session) onHalt(message *pluginv1alpha1.HaltToPlugin, ok bool) (*Event, error) {
	if !ok {
		return nil, ErrCoreLost
	}
	if halt := message.GetHalt(); halt != nil {
		s.receiver.Halt(halt.GetEpoch())
		return &Event{Halt: halt}, nil
	}
	if release := message.GetRelease(); release != nil {
		s.receiver.Release(release.GetDeviceNumbers(), release.GetEpoch())
		return &Event{Release: release}, nil
	}
	return nil, nil
}

func (s *Session) onMessage(message *pluginv1alpha1.CoreToPlugin) (*Event, error) {
	switch m := message.GetMessage().(type) {
	case nil:
		return nil, nil
	case *pluginv1alpha1.CoreToPlugin_Ping:
		s.setClock(m.Ping.GetNowNs())
		s.lastPing = time.Now()
		return nil, s.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_Pong{Pong: &pluginv1alpha1.Pong{Number: m.Ping.GetNumber()}}})
	case *pluginv1alpha1.CoreToPlugin_Act:
		action, report := s.receiver.Check(m.Act, s.NowNs())
		if report != nil {
			return nil, s.Report(report)
		}
		return &Event{Action: action}, nil
	case *pluginv1alpha1.CoreToPlugin_UnitRegistered:
		if err := s.onRegistered(m.UnitRegistered); err != nil {
			return nil, err
		}
	case *pluginv1alpha1.CoreToPlugin_UnitTakenOut:
		s.receiver.Remove(s.numbers[m.UnitTakenOut.GetUnit()]...)
		delete(s.numbers, m.UnitTakenOut.GetUnit())
	}
	return &Event{Message: message}, nil
}

func (s *Session) onRegistered(registered *pluginv1alpha1.UnitRegistered) error {
	s.mu.Lock()
	offer := s.offered[registered.GetUnit()]
	s.mu.Unlock()
	if len(offer.GetDevices()) != len(registered.GetDeviceNumbers()) {
		return fmt.Errorf("%w: not one number for each device of %s", ErrBroken, registered.GetUnit())
	}
	s.receiver.Remove(s.numbers[registered.GetUnit()]...)
	s.numbers[registered.GetUnit()] = registered.GetDeviceNumbers()
	for i, device := range offer.GetDevices() {
		k, ok := s.kinds[device.GetKind().GetName()]
		if !ok {
			return fmt.Errorf("%w: a kind that the plugin does not know: %s", ErrBroken, device.GetKind().GetName())
		}
		s.receiver.Add(registered.GetDeviceNumbers()[i], device.GetName(), k, registered.GetEpoch())
	}
	return nil
}
