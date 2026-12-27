// Package receive holds the receiver's check: what a connection looks at in every action before its
// own code runs. The Rust SDK decides the same; testdata/cases.json holds both to it.
package receive

import (
	"fmt"
	"math"
	"regexp"
	"strconv"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/reflect/protoreflect"
	"google.golang.org/protobuf/types/dynamicpb"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	kindv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/kind/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
)

var repeatKey = regexp.MustCompile(`^[a-z0-9-]{1,64}$`)

// Action is an action that passed the check.
type Action struct {
	RepeatKey    string
	Sending      uint32
	DeviceNumber uint64
	// Device is the device's name.
	Device string
	Type   string
	// Arguments is the kind's message, serialized.
	Arguments []byte
	// ExpiresNs is until when it may start, by the body's clock.
	ExpiresNs int64
}

type device struct {
	name     string
	kind     *kind.Package
	released uint64
}

// Receiver is what a connection knows of the core's run: its devices and their epochs. It is for one
// goroutine.
type Receiver struct {
	runID   string
	halted  uint64
	devices map[uint64]*device
}

// New returns a Receiver for one run of the core.
func New(runID string) *Receiver {
	return &Receiver{runID: runID, devices: map[uint64]*device{}}
}

// Add says that the core gave a device this number.
func (r *Receiver) Add(number uint64, name string, k *kind.Package, epoch uint64) {
	r.devices[number] = &device{name: name, kind: k, released: epoch}
}

// Remove says that the numbers are dead.
func (r *Receiver) Remove(numbers ...uint64) {
	for _, number := range numbers {
		delete(r.devices, number)
	}
}

// Halt says that the body was halted.
func (r *Receiver) Halt(epoch uint64) { r.halted = max(r.halted, epoch) }

// Release says that the holder of these devices is gone.
func (r *Receiver) Release(numbers []uint64, epoch uint64) {
	for _, number := range numbers {
		if d, ok := r.devices[number]; ok {
			d.released = max(d.released, epoch)
		}
	}
}

// Check looks at an action. Where the action does not pass, it returns what the connection reports,
// and nothing starts.
func (r *Receiver) Check(act *pluginv1alpha1.Act, nowNs int64) (*Action, *pluginv1alpha1.ActionReport) {
	envelope := act.GetEnvelope()
	report := &pluginv1alpha1.ActionReport{RepeatKey: envelope.GetRepeatKey(), Sending: envelope.GetSending()}
	end := func(outcome corev1alpha1.Outcome, reason corev1alpha1.EndReason, message string) (*Action, *pluginv1alpha1.ActionReport) {
		report.Report = &pluginv1alpha1.ActionReport_Ended{Ended: &corev1alpha1.End{Outcome: outcome, Reason: reason, Message: message}}
		return nil, report
	}
	invalid := func(message string) (*Action, *pluginv1alpha1.ActionReport) {
		return end(corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_INVALID, message)
	}
	const none = corev1alpha1.EndReason_END_REASON_UNSPECIFIED

	if envelope == nil {
		return invalid("the action has no envelope")
	}
	content := &corev1alpha1.ActionContent{}
	if err := proto.Unmarshal(act.GetContent(), content); err != nil {
		return invalid("the content cannot be read")
	}
	if envelope.GetRunId() != r.runID {
		return end(corev1alpha1.Outcome_OUTCOME_GONE, none, "the action is from another run")
	}
	d, ok := r.devices[envelope.GetDeviceNumber()]
	if !ok {
		return end(corev1alpha1.Outcome_OUTCOME_GONE, none, "the device's number is dead")
	}
	if envelope.GetEpoch() < r.halted {
		return end(corev1alpha1.Outcome_OUTCOME_CANCELLED, corev1alpha1.EndReason_END_REASON_HALT, "the body was halted")
	}
	if envelope.GetEpoch() < d.released {
		report.Report = &pluginv1alpha1.ActionReport_NotStarted{NotStarted: &pluginv1alpha1.NotStarted{}}
		return nil, report
	}
	if envelope.GetExpiresNs() < nowNs {
		return end(corev1alpha1.Outcome_OUTCOME_EXPIRED, none, "the time to start is over")
	}
	if content.GetDevice() != d.name {
		return invalid("the number belongs to another device")
	}
	if !repeatKey.MatchString(envelope.GetRepeatKey()) || envelope.GetSending() == 0 {
		return invalid("the repeat key or the sending number is not one")
	}
	action, ok := d.kind.Actions[content.GetType()]
	if !ok {
		return invalid("the kind has no such action type")
	}
	if action.Rule.GetNeedsObservation() && content.GetObservation() == 0 {
		return invalid("the action names no observation")
	}
	arguments := dynamicpb.NewMessage(action.Arguments)
	if err := proto.Unmarshal(content.GetArguments(), arguments); err != nil {
		return invalid("the arguments cannot be read")
	}
	if err := checkMessage(d.kind, arguments); err != nil {
		return invalid(err.Error())
	}
	return &Action{
		RepeatKey:    envelope.GetRepeatKey(),
		Sending:      envelope.GetSending(),
		DeviceNumber: envelope.GetDeviceNumber(),
		Device:       content.GetDevice(),
		Type:         content.GetType(),
		Arguments:    content.GetArguments(),
		ExpiresNs:    envelope.GetExpiresNs(),
	}, nil
}

func checkMessage(k *kind.Package, message protoreflect.Message) error {
	if len(message.GetUnknown()) > 0 {
		return fmt.Errorf("%s holds an unknown field", message.Descriptor().Name())
	}
	fields := message.Descriptor().Fields()
	for i := range fields.Len() {
		field := fields.Get(i)
		if rule, ok := k.Fields[field.FullName()]; ok {
			if err := checkField(rule, message, field); err != nil {
				return fmt.Errorf("the field %s %w", field.Name(), err)
			}
		}
	}
	var err error
	known := func(field protoreflect.FieldDescriptor, value protoreflect.Value) error {
		if enum := field.Enum(); enum != nil && enum.Values().ByNumber(value.Enum()) == nil {
			return fmt.Errorf("the field %s holds an unknown value %d", field.Name(), value.Enum())
		}
		return nil
	}
	message.Range(func(field protoreflect.FieldDescriptor, value protoreflect.Value) bool {
		switch {
		case field.IsMap():
			value.Map().Range(func(_ protoreflect.MapKey, entry protoreflect.Value) bool {
				if field.MapValue().Message() == nil {
					err = known(field.MapValue(), entry)
				} else {
					err = checkMessage(k, entry.Message())
				}
				return err == nil
			})
		case field.IsList():
			for i := 0; i < value.List().Len() && err == nil; i++ {
				if field.Message() == nil {
					err = known(field, value.List().Get(i))
				} else {
					err = checkMessage(k, value.List().Get(i).Message())
				}
			}
		case field.Message() == nil:
			err = known(field, value)
		default:
			err = checkMessage(k, value.Message())
		}
		return err == nil
	})
	return err
}

type fieldError string

func (e fieldError) Error() string { return string(e) }

func checkField(rule *kindv1alpha1.FieldRule, message protoreflect.Message, field protoreflect.FieldDescriptor) error {
	set := message.Has(field)
	if oneof := field.ContainingOneof(); oneof != nil {
		if rule.GetRequired() && message.WhichOneof(oneof) == nil {
			return fieldError("is missing")
		}
	} else if rule.GetRequired() && !set {
		return fieldError("is missing")
	}
	if !set {
		return nil
	}
	value := message.Get(field)
	items := -1
	switch {
	case field.IsMap():
		items = value.Map().Len()
	case field.IsList():
		items = value.List().Len()
	}
	if items >= 0 {
		if most := rule.GetMaxItems(); most != 0 && items > int(most) {
			return fieldError("has too many entries")
		}
		return nil
	}
	length, number, isNumber := -1, int64(0), true
	switch v := value.Interface().(type) {
	case string:
		length, isNumber = len(v), false
	case []byte:
		length, isNumber = len(v), false
	case int32:
		number = int64(v)
	case int64:
		number = v
	case uint32:
		number = int64(v)
	case uint64:
		number = int64(min(v, math.MaxInt64))
	case protoreflect.EnumNumber:
		number = int64(v)
	default:
		isNumber = false
	}
	switch {
	case length == 0 && rule.GetRequired():
		return fieldError("is empty")
	case length >= 0 && uint64(length) < rule.GetMinBytes():
		return fieldError("is too short")
	case length >= 0 && rule.GetMaxBytes() != 0 && uint64(length) > rule.GetMaxBytes():
		return fieldError("is too long")
	case isNumber && rule.GetHasRange() && (number < rule.GetMin() || number > rule.GetMax()):
		return fieldError("is out of range: " + strconv.FormatInt(number, 10))
	}
	return nil
}
