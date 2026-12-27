package brain

import (
	"context"
	"fmt"
	"slices"
	"time"

	commandv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1alpha1"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"google.golang.org/protobuf/proto"
)

func (s *service) read(ctx context.Context) {
	for {
		message, err := s.core.Next(ctx)
		if err != nil {
			s.closed <- err
			return
		}
		select {
		case s.messages <- message:
		case <-ctx.Done():
			return
		}
	}
}

// receive takes in one message, or returns true when the timer fired first. Every wait of the brain
// goes through it or through overdueTimer, so that a command's time ends wherever the brain is.
func (s *service) receive(ctx context.Context, timer <-chan time.Time) (bool, error) {
	select {
	case message := <-s.messages:
		s.handle(message)
		return false, nil
	case err := <-s.closed:
		return false, fmt.Errorf("read from the core: %w", err)
	case <-timer:
		return true, nil
	case <-s.overdueTimer():
		return false, s.stopOverdue()
	case <-ctx.Done():
		return false, ctx.Err()
	}
}

// overdueTimer fires when the next command left running has had its time. It is nil without one.
func (s *service) overdueTimer() <-chan time.Time {
	var next int64
	for key, command := range s.state.Running {
		if !s.overdue[key] && (next == 0 || command.DeadlineNs < next) {
			next = command.DeadlineNs
		}
	}
	if next == 0 {
		return nil
	}
	if next != s.overdueAt {
		s.overdueAt, s.overdueFires = next, s.clock.After(s.until(next))
	}
	return s.overdueFires
}

// await takes in messages until done says so.
func (s *service) await(ctx context.Context, done func() bool) error {
	for !done() {
		if _, err := s.receive(ctx, nil); err != nil {
			return err
		}
	}
	return nil
}

func (s *service) handle(message Message) {
	if message.Halt {
		s.halted = true
		return
	}
	switch m := message.From.GetMessage().(type) {
	case *pluginv1.CoreToPlugin_BrainStart:
		s.prefix = m.BrainStart.GetKeyPrefix()
		s.nextRecord = m.BrainStart.GetNextRecord()
	case *pluginv1.CoreToPlugin_StateSnapshot:
		s.snapshot = append(s.snapshot, m.StateSnapshot.GetPart().GetData()...)
	case *pluginv1.CoreToPlugin_StateRecord:
		number := m.StateRecord.GetNumber()
		if len(s.records) == 0 || s.lastLoaded != number {
			s.records = append(s.records, nil)
			s.lastLoaded = number
		}
		last := len(s.records) - 1
		s.records[last] = append(s.records[last], m.StateRecord.GetPart().GetData()...)
	case *pluginv1.CoreToPlugin_BodyState:
		s.halted = m.BodyState.GetHalted()
	case *pluginv1.CoreToPlugin_DeviceList:
		s.takeDevices(m.DeviceList.GetDevices())
	case *pluginv1.CoreToPlugin_StreamEvent:
		s.takeToolList(m.StreamEvent)
	case *pluginv1.CoreToPlugin_Input:
		input := m.Input
		if input.GetHalted() != nil && s.caughtUp {
			// The halt socket may not have been read yet. BodyState says when it is over, and at a
			// start it has said already what holds now.
			s.halted = true
		}
		if !s.known[input.GetNumber()] {
			s.known[input.GetNumber()] = true
			s.inbox = append(s.inbox, input)
		}
	case *pluginv1.CoreToPlugin_CaughtUp:
		s.caughtUp = true
	case *pluginv1.CoreToPlugin_ActionAccepted:
		s.accepted[m.ActionAccepted.GetRepeatKey()] = true
	case *pluginv1.CoreToPlugin_ActionRefused:
		s.refused[m.ActionRefused.GetRepeatKey()] = m.ActionRefused
	case *pluginv1.CoreToPlugin_ActionState:
		key := m.ActionState.GetRepeatKey()
		if end := m.ActionState.GetEnded(); end != nil {
			s.ends[key] = end
		}
		s.states[key] = m.ActionState
	case *pluginv1.CoreToPlugin_ActionEnd:
		s.ends[m.ActionEnd.GetRepeatKey()] = m.ActionEnd.GetEnd()
	case *pluginv1.CoreToPlugin_ActionOutput:
		s.takeOutput(m.ActionOutput)
	case *pluginv1.CoreToPlugin_StateStored:
		s.stored = &storeAnswer{stored: m.StateStored}
	case *pluginv1.CoreToPlugin_StateRefused:
		s.stored = &storeAnswer{refused: m.StateRefused}
	}
}

// takeDevices keeps the new list and notes what is no longer in it.
func (s *service) takeDevices(devices []*corev1.Device) {
	for _, old := range s.devices {
		if !slices.ContainsFunc(devices, func(d *corev1.Device) bool { return d.GetNumber() == old.GetNumber() }) {
			s.gone = append(s.gone, old.GetName())
		}
	}
	s.devices = devices
}

// outputBuffer is the last part of what a running command printed.
type outputBuffer struct {
	next uint64
	data []byte
}

func (s *service) takeOutput(output *pluginv1.ActionOutput) {
	piece := output.GetPiece()
	decoded := &commandv1.Output{}
	if proto.Unmarshal(piece.GetData(), decoded) != nil {
		return
	}
	buffer := s.output[output.GetRepeatKey()]
	if buffer == nil {
		buffer = &outputBuffer{}
		s.output[output.GetRepeatKey()] = buffer
	}
	if piece.GetNextOffset() <= buffer.next {
		return
	}
	buffer.next = piece.GetNextOffset()
	buffer.data = append(buffer.data, decoded.GetData()...)
	if extra := len(buffer.data) - 4*wholeResultChars; extra > 0 {
		buffer.data = buffer.data[extra:]
	}
}

// stopPending says that a cancel or a halt waits to be written down, or that the body is halted.
func (s *service) stopPending() bool {
	if s.halted {
		return true
	}
	for _, input := range s.inbox {
		if input.GetCancel() != nil || input.GetHalted() != nil {
			return true
		}
	}
	return false
}
