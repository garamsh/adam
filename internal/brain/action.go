package brain

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strconv"
	"strings"
	"time"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"google.golang.org/protobuf/proto"
)

const (
	validFor = 60 * time.Second
	// refusedRetry and refusedTries bound the wait for a device that the core cannot take an action
	// for at the moment.
	refusedRetry = time.Second
	refusedTries = 60
)

// action is one action of the brain.
type action struct {
	key    string
	device string
	typ    string
	args   proto.Message
}

// progress is where an action is.
type progress struct {
	// end is set when the action has ended.
	end *corev1.End
	// notSent says that it never started and was not sent now, because a stop or a halt forbids it.
	notSent bool
	// waiting says that it runs and the wait is over: its time ran out, or an input came.
	waiting bool
	// stopped says that a cancel or a halt came while it was waited for.
	stopped bool
}

func (s *service) actionKey(record uint64, call, step int) string {
	return fmt.Sprintf("%s%d-%d-%d", s.prefix, record, call, step)
}

func (s *service) textKey(record uint64) string {
	return s.prefix + strconv.FormatUint(record, 10)
}

// awayError says that a device is not there. It may come back: a connection that broke is started
// again.
type awayError struct{ text string }

func (e awayError) Error() string { return e.text }

// deviceForCall finds the device of a call under a key. It waits for one that is away, as long as
// start does for one that the core cannot take an action for: a connection that is started again is
// back in seconds, and a model that is told at once asks the same again until it counts as stuck.
// Nothing is waited for when the call was sent before a restart, or when a stop or a halt waits: the
// steps after it find that out, and need no device for it. What it says of a device that is away is
// for the model, and is empty otherwise.
func (s *service) deviceForCall(ctx context.Context, kind, name, key string, walled bool) (found, away string, err error) {
	for tries := 1; ; tries++ {
		device, err := s.device(kind, name)
		if err == nil {
			return device.GetName(), "", nil
		}
		if walled {
			return name, "", nil
		}
		if tries == 1 {
			// The call may have been sent before a restart, to a device that is away now.
			never, asked := s.neverSent(ctx, key)
			if asked != nil || !never {
				return name, "", asked
			}
		}
		if !errors.As(err, &awayError{}) || tries >= refusedTries {
			return "", err.Error(), nil
		}
		if err := s.sleep(ctx, refusedRetry); err != nil {
			return "", "", err
		}
		if s.stopPending() {
			return name, "", nil
		}
	}
}

// device finds a device of a kind by its name. An empty name finds the only one.
func (s *service) device(kind, name string) (*corev1.Device, error) {
	var found []*corev1.Device
	for _, device := range s.devices {
		if kindName(device.GetKind().GetName()) == kind && (name == "" || device.GetName() == name) {
			found = append(found, device)
		}
	}
	switch {
	case len(found) == 1:
		return found[0], nil
	case len(found) == 0 && name == "":
		return nil, awayError{"the " + kind + " device is away"}
	case len(found) == 0:
		return nil, awayError{"the device " + name + " is away"}
	}
	names := make([]string, 0, len(found))
	for _, device := range found {
		names = append(names, device.GetName())
	}
	return nil, fmt.Errorf("say which device: %s", strings.Join(names, ", "))
}

// kindName is the middle of adam.garam.sh/<kind>/<version>.
func kindName(name string) string {
	parts := strings.Split(name, "/")
	if len(parts) != 3 || parts[0] != "adam.garam.sh" {
		return ""
	}
	return parts[1]
}

// askKey asks the core what became of a key and waits for the answer.
func (s *service) askKey(ctx context.Context, key string) (progress, error) {
	s.sent[key] = true
	delete(s.states, key)
	var from uint64
	if buffer := s.output[key]; buffer != nil {
		from = buffer.next
	}
	if err := s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_AskAction{AskAction: &pluginv1.AskAction{RepeatKey: key, OutputFrom: from}}}); err != nil {
		return progress{}, err
	}
	if err := s.await(ctx, func() bool { return s.states[key] != nil || s.ends[key] != nil }); err != nil {
		return progress{}, err
	}
	return progress{end: s.ends[key], notSent: s.ends[key] == nil && s.states[key].GetNotStarted() != nil}, nil
}

// neverSent says that the core has no action under the key.
func (s *service) neverSent(ctx context.Context, key string) (bool, error) {
	got, err := s.askKey(ctx, key)
	return got.notSent, err
}

// start makes sure that the action is under way or has ended: it asks by the key first, and sends it
// when it was not started. With walled set, or a stop or a halt waiting, nothing is sent.
func (s *service) start(ctx context.Context, a action, walled bool) (progress, error) {
	got, err := s.askKey(ctx, a.key)
	if err != nil || !got.notSent {
		return got, err
	}
	if walled || s.stopPending() {
		return got, nil
	}
	content, err := encodeContent(a)
	if err != nil {
		return progress{}, err
	}
	for tries := 1; ; tries++ {
		device, err := s.device(deviceKind(a.typ), a.device)
		var refusal pluginv1.Refusal
		reason := ""
		if err != nil {
			refusal, reason = pluginv1.Refusal_REFUSAL_GONE, err.Error()
		} else {
			delete(s.states, a.key)
			delete(s.accepted, a.key)
			delete(s.refused, a.key)
			if err := s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_SendAction{SendAction: &pluginv1.SendAction{
				Content:      content,
				RunId:        s.config.RunID,
				DeviceNumber: device.GetNumber(),
				Epoch:        device.GetEpoch(),
				ValidForMs:   uint32(validFor.Milliseconds()),
				RepeatKey:    a.key,
			}}}); err != nil {
				return progress{}, err
			}
			if err := s.await(ctx, func() bool {
				return s.accepted[a.key] || s.refused[a.key] != nil || s.states[a.key] != nil || s.ends[a.key] != nil
			}); err != nil {
				return progress{}, err
			}
			refused := s.refused[a.key]
			if refused == nil {
				return progress{end: s.ends[a.key]}, nil
			}
			refusal, reason = refused.GetRefusal(), refused.GetReason()
		}
		switch refusal {
		case pluginv1.Refusal_REFUSAL_HALTED:
			s.halted = true
			return progress{notSent: true}, nil
		case pluginv1.Refusal_REFUSAL_DISK_FULL:
		case pluginv1.Refusal_REFUSAL_AWAY, pluginv1.Refusal_REFUSAL_TOO_MANY_OPEN, pluginv1.Refusal_REFUSAL_GONE, pluginv1.Refusal_REFUSAL_OLD_EPOCH:
			if tries >= refusedTries {
				return progress{end: refusedEnd(reason)}, nil
			}
		default:
			return progress{end: refusedEnd(reason)}, nil
		}
		if err := s.sleep(ctx, refusedRetry); err != nil {
			return progress{}, err
		}
		if s.stopPending() {
			return progress{notSent: true}, nil
		}
	}
}

// refusedEnd stands for the end of an action that the core would not take.
func refusedEnd(reason string) *corev1.End {
	return &corev1.End{Outcome: corev1.Outcome_OUTCOME_FAILED, Message: "the action was refused: " + reason}
}

func deviceKind(actionType string) string {
	switch actionType {
	case "start":
		return "command"
	case "read", "write":
		return "files"
	case "say":
		return "text"
	}
	return "tools"
}

func encodeContent(a action) ([]byte, error) {
	arguments, err := proto.MarshalOptions{Deterministic: true}.Marshal(a.args)
	if err != nil {
		return nil, fmt.Errorf("encode the arguments: %w", err)
	}
	content, err := proto.MarshalOptions{Deterministic: true}.Marshal(&corev1.ActionContent{Device: a.device, Type: a.typ, Arguments: arguments})
	if err != nil {
		return nil, fmt.Errorf("encode the action: %w", err)
	}
	return content, nil
}

// cancel asks the core to stop an action.
func (s *service) cancel(key string) error {
	return s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_CancelAction{CancelAction: &pluginv1.CancelAction{RepeatKey: key}}})
}

// wait waits for the end of an action that is under way. deadlineNs of zero waits for ever. With
// inputEnds, a new input ends the waiting. A cancel or a halt ends it unless walled is set.
func (s *service) wait(ctx context.Context, key string, deadlineNs int64, inputEnds, walled bool) (progress, error) {
	var timer <-chan time.Time
	if deadlineNs != 0 {
		timer = s.clock.After(s.until(deadlineNs))
	}
	for {
		if end := s.ends[key]; end != nil {
			return progress{end: end}, nil
		}
		if s.states[key].GetNotStarted() != nil {
			return progress{notSent: true}, nil
		}
		if !walled && s.stopPending() {
			return progress{stopped: true}, nil
		}
		if inputEnds && slices.ContainsFunc(s.inbox, func(i *pluginv1.Input) bool { return i.GetSaid() != nil }) {
			return progress{waiting: true}, nil
		}
		fired, err := s.receive(ctx, timer)
		if err != nil {
			return progress{}, err
		}
		if fired {
			return progress{waiting: true}, nil
		}
	}
}

// finish starts an action and waits for its end. Behind a wall it cancels one that runs.
func (s *service) finish(ctx context.Context, a action, walled bool) (progress, error) {
	got, err := s.start(ctx, a, walled)
	if err != nil || got.end != nil || got.notSent {
		return got, err
	}
	if walled {
		if err := s.cancel(a.key); err != nil {
			return progress{}, err
		}
	}
	return s.wait(ctx, a.key, 0, false, walled)
}
