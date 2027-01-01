package brain

import (
	"context"
	"encoding/json"
	"fmt"
	"time"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

const (
	statePartBytes = 8 << 20
	// A write that a full disk refused goes out again after diskRetryFirst, then after twice as
	// long each time, up to diskRetryMost.
	diskRetryFirst = 500 * time.Millisecond
	diskRetryMost  = time.Minute
)

// write puts a record into the log, waits until it is on the disk and takes it into the state.
// inputs are the inputs that the record holds, settled the keys whose end it holds or that are
// given up.
func (s *service) write(ctx context.Context, r *record, inputs []uint64, settled []string) error {
	data, err := json.Marshal(r)
	if err != nil {
		return fmt.Errorf("encode a record: %w", err)
	}
	number := s.nextRecord
	stopPoint(r, "before")
	if err := s.store(ctx, data, &pluginv1.StateWrite{What: &pluginv1.StateWrite_Record{Record: number}}, inputs, settled); err != nil {
		return err
	}
	stopPoint(r, "after")
	s.nextRecord++
	s.written = true
	if r.Stop != nil {
		s.askedTooLong = false
	}
	s.state.apply(number, r)
	for _, key := range settled {
		delete(s.ends, key)
		delete(s.states, key)
		delete(s.output, key)
		delete(s.contents, key)
	}
	return nil
}

// writeSnapshot lets the state stand for the records so far.
func (s *service) writeSnapshot(ctx context.Context) error {
	data, err := json.Marshal(&s.state)
	if err != nil {
		return fmt.Errorf("encode the snapshot: %w", err)
	}
	head := &pluginv1.StateWrite{What: &pluginv1.StateWrite_SnapshotUpTo{SnapshotUpTo: s.nextRecord - 1}}
	stopPoint(nil, "before")
	if err := s.store(ctx, data, head, nil, nil); err != nil {
		return err
	}
	stopPoint(nil, "after")
	s.snapshotted = s.nextRecord - 1
	return nil
}

// store sends one write in its parts and waits for the core's answer. A full disk holds the brain
// here, with the same write.
func (s *service) store(ctx context.Context, data []byte, head *pluginv1.StateWrite, inputs []uint64, settled []string) error {
	for delay := diskRetryFirst; ; delay = min(2*delay, diskRetryMost) {
		s.stored = nil
		for start := 0; ; start += statePartBytes {
			end := min(start+statePartBytes, len(data))
			last := end == len(data)
			write := &pluginv1.StateWrite{What: head.GetWhat(), Part: &pluginv1.StatePart{Data: data[start:end], Last: last}}
			if last {
				write.HeldInputs, write.SettledKeys = inputs, settled
			}
			if err := s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_StateWrite{StateWrite: write}}); err != nil {
				return err
			}
			if last {
				break
			}
		}
		if err := s.await(ctx, func() bool { return s.stored != nil }); err != nil {
			return err
		}
		refused := s.stored.refused
		if refused == nil {
			return nil
		}
		if refused.GetRefusal() != pluginv1.StateRefusal_STATE_REFUSAL_DISK_FULL {
			return fmt.Errorf("%w: %s", ErrStateRefused, refused.GetReason())
		}
		if err := s.report(corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_DISK, "the state cannot be written"); err != nil {
			return err
		}
		if err := s.sleep(ctx, delay); err != nil {
			return err
		}
	}
}

// sleep takes in messages until d has passed.
func (s *service) sleep(ctx context.Context, d time.Duration) error {
	timer := s.clock.After(d)
	for {
		fired, err := s.receive(ctx, timer)
		if err != nil || fired {
			return err
		}
	}
}

func (s *service) send(message *pluginv1.PluginToCore) error {
	if err := s.core.Send(message); err != nil {
		return fmt.Errorf("send to the core: %w", err)
	}
	return nil
}

// report tells the host what the brain does, when that changed.
func (s *service) report(activity corev1.BrainActivity, message string) error {
	return s.tell(&pluginv1.BrainReport{Activity: activity, Message: message})
}

func (s *service) tell(report *pluginv1.BrainReport) error {
	// A brain that gave up says so while its report of the stop is still due, and again after it.
	report.NoWork = report.GetActivity() == corev1.BrainActivity_BRAIN_ACTIVITY_STUCK && !s.busy()
	if s.activity == report.GetActivity() && s.noWork == report.GetNoWork() {
		return nil
	}
	s.activity, s.noWork = report.GetActivity(), report.GetNoWork()
	return s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_BrainReport{BrainReport: report}})
}
