//go:build unix

package plugin

import (
	"fmt"
	"sync"
	"time"

	"google.golang.org/protobuf/proto"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

// queueSize is the most messages that wait for the core to read them.
const queueSize = 256

// offer is a registration that the core has not answered.
type offer struct {
	devices   []*pluginv1alpha1.DeviceOffer
	withdrawn bool
}

// outbox holds what waits for the core to read it, and the units as the core has been told of them.
type outbox struct {
	// room holds one token for each message that waits or has its place kept.
	room  chan struct{}
	queue chan *pluginv1alpha1.PluginToCore
	// closing is closed when nothing more is sent, written when the writer has ended.
	closing chan struct{}
	written chan struct{}

	mu sync.Mutex
	// offered is by unit, oldest first.
	offered map[string][]*offer
	// numbers holds those of the units that are registered.
	numbers map[string][]uint64
	// dead holds numbers of withdrawn units that the receiver still takes for alive.
	dead []uint64
	// ended holds sendings whose end was reported and that the receiver may still take for open.
	ended []*pluginv1alpha1.ActionReport
}

func newOutbox() *outbox {
	return &outbox{
		room:    make(chan struct{}, queueSize),
		queue:   make(chan *pluginv1alpha1.PluginToCore, queueSize),
		closing: make(chan struct{}),
		written: make(chan struct{}),
		offered: map[string][]*offer{},
		numbers: map[string][]uint64{},
	}
}

// put sends a message for which room is taken.
func (o *outbox) put(message *pluginv1alpha1.PluginToCore) {
	o.mu.Lock()
	defer o.mu.Unlock()
	switch m := message.GetMessage().(type) {
	case *pluginv1alpha1.PluginToCore_RegisterUnit:
		unit := m.RegisterUnit
		o.offered[unit.GetUnit()] = append(o.offered[unit.GetUnit()], &offer{devices: unit.GetDevices()})
	case *pluginv1alpha1.PluginToCore_WithdrawUnit:
		unit := m.WithdrawUnit.GetUnit()
		o.dead = append(o.dead, o.numbers[unit]...)
		delete(o.numbers, unit)
		for _, offer := range o.offered[unit] {
			offer.withdrawn = true
		}
	case *pluginv1alpha1.PluginToCore_ActionReport:
		if m.ActionReport.GetEnded() != nil || m.ActionReport.GetNotStarted() != nil {
			o.ended = append(o.ended, m.ActionReport)
		}
	}
	// Under the lock, so that the units are noted in the order sent. There is room.
	o.queue <- message
}

// answered returns the oldest registration of a unit without an answer, or nil.
func (o *outbox) answered(unit string) *offer {
	o.mu.Lock()
	defer o.mu.Unlock()
	offers := o.offered[unit]
	if len(offers) == 0 {
		return nil
	}
	o.offered[unit] = offers[1:]
	return offers[0]
}

// setNumbers replaces the numbers of a unit and returns those it had.
func (o *outbox) setNumbers(unit string, numbers []uint64) []uint64 {
	o.mu.Lock()
	defer o.mu.Unlock()
	old := o.numbers[unit]
	if numbers == nil {
		delete(o.numbers, unit)
	} else {
		o.numbers[unit] = numbers
	}
	return old
}

// takeEnds returns the numbers and the sendings that ended since it was called last.
func (o *outbox) takeEnds() ([]uint64, []*pluginv1alpha1.ActionReport) {
	o.mu.Lock()
	defer o.mu.Unlock()
	dead, ended := o.dead, o.ended
	o.dead, o.ended = nil, nil
	return dead, ended
}

// write writes the queue until the session closes or the core is lost.
func (o *outbox) write(to deadlineWriter, lostAfter time.Duration) {
	defer close(o.written)
	for {
		select {
		case message := <-o.queue:
			if o.writeOne(to, message, lostAfter) != nil {
				return
			}
		case <-o.closing:
			for {
				select {
				case message := <-o.queue:
					if o.writeOne(to, message, lostAfter) != nil {
						return
					}
				default:
					return
				}
			}
		}
	}
}

func (o *outbox) writeOne(to deadlineWriter, message proto.Message, within time.Duration) error {
	<-o.room
	return writeWithin(to, message, within)
}

type deadlineWriter interface {
	Write(b []byte) (int, error)
	SetWriteDeadline(t time.Time) error
}

// writeWithin writes a frame. The core is lost when it has not read it in time.
func writeWithin(to deadlineWriter, message proto.Message, within time.Duration) error {
	if err := to.SetWriteDeadline(time.Now().Add(within)); err != nil {
		return fmt.Errorf("%w: %w", ErrCoreLost, err)
	}
	if err := frame.Write(to, message); err != nil {
		return fmt.Errorf("%w: %w", ErrCoreLost, err)
	}
	return nil
}
