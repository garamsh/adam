// Package receive holds the receiver's check: what a connection looks at in every action, and in every
// piece of an output that flows, before its own code runs. The Rust SDK decides the same; testdata
// holds both to it.
package receive

import (
	"fmt"
	"maps"
	"math"
	"regexp"
	"slices"

	"google.golang.org/protobuf/encoding/protowire"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/reflect/protoreflect"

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
	// Observation is the sequence number of the event it was decided from, or 0 where it names none.
	Observation uint64
}

type device struct {
	name     string
	kind     *kind.Package
	released uint64
	// seenOn is the device whose events its actions are decided from.
	seenOn uint64
}

// present holds the sequence numbers of the events of a device that hold, from the first to the last.
type present struct{ since, last uint64 }

// Receiver is what a connection knows of the core's run: its devices with their epochs, and the outputs
// that flow to them. It is for one goroutine.
type Receiver struct {
	runID   string
	halted  uint64
	devices map[uint64]*device
	// released holds the epochs of releases that came before the number they name, since the two
	// sockets have no order between them.
	released map[uint64]uint64
	outputs  map[outputKey]*output
	// cutEarly holds the sendings that were cut off and are not open here. The action of one may still
	// come, for the same reason.
	cutEarly map[outputKey]struct{}
	seen     map[uint64]present
	// taken holds the devices that a person has.
	taken map[uint64]struct{}
}

// New returns a Receiver for one run of the core.
func New(runID string) *Receiver {
	return &Receiver{
		runID: runID, devices: map[uint64]*device{}, released: map[uint64]uint64{},
		outputs: map[outputKey]*output{}, cutEarly: map[outputKey]struct{}{},
		seen: map[uint64]present{}, taken: map[uint64]struct{}{},
	}
}

// Add says that the core gave a device this number.
func (r *Receiver) Add(number uint64, name string, k *kind.Package, epoch uint64) {
	r.devices[number] = &device{name: name, kind: k, released: max(epoch, r.released[number]), seenOn: number}
	delete(r.released, number)
}

// SeenOn says that the device is seen on this other one, whose events its actions are decided from.
func (r *Receiver) SeenOn(number, on uint64) {
	if d, ok := r.devices[number]; ok {
		d.seenOn = on
	}
}

// Holds says that of the events of this device those hold that the connection sent from since to last.
func (r *Receiver) Holds(number, since, last uint64) {
	if _, ok := r.devices[number]; ok {
		r.seen[number] = present{since, last}
	}
}

// Taken says that a person has these devices and no others.
func (r *Receiver) Taken(numbers ...uint64) {
	clear(r.taken)
	for _, number := range numbers {
		r.taken[number] = struct{}{}
	}
}

// Remove says that the numbers are dead.
func (r *Receiver) Remove(numbers ...uint64) {
	for _, number := range numbers {
		delete(r.devices, number)
		delete(r.seen, number)
	}
	maps.DeleteFunc(r.outputs, func(_ outputKey, o *output) bool { return slices.Contains(numbers, o.deviceNumber) })
}

// Halt says that the body was halted. It returns the outputs from before, which have to stop.
func (r *Receiver) Halt(epoch uint64) []*Cut {
	r.halted = max(r.halted, epoch)
	return r.cut(corev1alpha1.EndReason_END_REASON_HALT, "the body was halted", func(o *output) bool { return o.epoch < epoch })
}

// Release says that the holder of these devices is gone or another. It returns its outputs that have
// to stop: all of them when another brain has the devices now, and else those whose last piece had not
// come.
func (r *Receiver) Release(release *pluginv1alpha1.Release) []*Cut {
	numbers, epoch := release.GetDeviceNumbers(), release.GetEpoch()
	for _, number := range numbers {
		if d, ok := r.devices[number]; ok {
			d.released = max(d.released, epoch)
		} else {
			r.released[number] = max(r.released[number], epoch)
		}
	}
	return r.cut(corev1alpha1.EndReason_END_REASON_SENDER_GONE, "who sent it is gone", func(o *output) bool {
		return (release.GetHandedOver() || !o.whole) && o.epoch < epoch && slices.Contains(numbers, o.deviceNumber)
	})
}

// Check looks at an action. Where the action does not pass, it returns what the connection reports,
// and nothing starts.
func (r *Receiver) Check(act *pluginv1alpha1.Act, nowNs int64) (*Action, *pluginv1alpha1.ActionReport) {
	envelope := act.GetEnvelope()
	report := &pluginv1alpha1.ActionReport{RepeatKey: envelope.GetRepeatKey(), Sending: envelope.GetSending()}
	end := func(outcome corev1alpha1.Outcome, reason corev1alpha1.EndReason, message string) (*Action, *pluginv1alpha1.ActionReport) {
		ended := &corev1alpha1.End{Outcome: outcome, Reason: reason, Message: message}
		if r.opensAnOutput(act) {
			ended.Position = proto.Uint64(0)
		}
		report.Report = &pluginv1alpha1.ActionReport_Ended{Ended: ended}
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
	// The decoder keeps a known field that is in another form as an unknown one.
	for rest := content.ProtoReflect().GetUnknown(); len(rest) > 0; {
		number, _, n := protowire.ConsumeField(rest)
		if n < 0 || content.ProtoReflect().Descriptor().Fields().ByNumber(number) != nil {
			return invalid("the content cannot be read")
		}
		rest = rest[n:]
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
	if _, taken := r.taken[envelope.GetDeviceNumber()]; taken {
		return end(corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_TAKEN, "a person has the device")
	}
	// Of a device that shows nothing no observation is known, and only an action that needs one is refused
	// for it.
	observation, needed := content.GetObservation(), action.Rule.GetNeedsObservation()
	seen, shows := r.seen[d.seenOn]
	switch {
	case observation == 0 && needed:
		return invalid("the action names no observation")
	case observation == 0, !shows && !needed:
	case observation > seen.last:
		return invalid("the action names an observation that there is not")
	case observation < seen.since:
		return end(corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_STALE, "what it was decided from no longer holds")
	}
	if err := checkKindMessage(d.kind, action.Arguments, content.GetArguments()); err != nil {
		return invalid(err.Error())
	}
	key := outputKey{envelope.GetRepeatKey(), envelope.GetSending()}
	if _, cut := r.cutEarly[key]; cut && action.Piece != nil {
		return end(corev1alpha1.Outcome_OUTCOME_CANCELLED, corev1alpha1.EndReason_END_REASON_CANCEL, "it was cut off before it came")
	}
	// The same sending once more is the same output.
	if _, open := r.outputs[key]; !open && action.Piece != nil {
		r.outputs[key] = &output{deviceNumber: envelope.GetDeviceNumber(), epoch: envelope.GetEpoch(), kind: d.kind, piece: action.Piece}
	}
	return &Action{
		RepeatKey:    envelope.GetRepeatKey(),
		Sending:      envelope.GetSending(),
		DeviceNumber: envelope.GetDeviceNumber(),
		Device:       content.GetDevice(),
		Type:         content.GetType(),
		Arguments:    content.GetArguments(),
		ExpiresNs:    envelope.GetExpiresNs(),
		Observation:  content.GetObservation(),
	}, nil
}

func checkMessage(k *kind.Package, message protoreflect.Message) error {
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
	if rule.GetRequired() {
		oneof := field.ContainingOneof()
		if oneof == nil && !set || oneof != nil && message.WhichOneof(oneof) == nil {
			return fieldError("is missing")
		}
	}
	// A number that nobody sent and that cannot say so is 0 for the connection.
	if !set && (!rule.GetHasRange() || field.HasPresence()) {
		return nil
	}
	value := message.Get(field)
	tooMany := func(entries int) bool { return rule.GetMaxItems() != 0 && uint64(entries) > uint64(rule.GetMaxItems()) }
	switch {
	case field.IsMap():
		if tooMany(value.Map().Len()) {
			return fieldError("has too many entries")
		}
		return nil
	case field.IsList():
		if tooMany(value.List().Len()) {
			return fieldError("has too many entries")
		}
		for i := range value.List().Len() {
			if err := checkOne(rule, value.List().Get(i)); err != nil {
				return err
			}
		}
		return nil
	case rule.GetRequired() && isEmpty(value):
		return fieldError("is empty")
	default:
		return checkOne(rule, value)
	}
}

func isEmpty(value protoreflect.Value) bool {
	switch v := value.Interface().(type) {
	case string:
		return v == ""
	case []byte:
		return len(v) == 0
	default:
		return false
	}
}

func checkOne(rule *kindv1alpha1.FieldRule, value protoreflect.Value) error {
	inRange := true
	switch v := value.Interface().(type) {
	case string:
		return checkLength(rule, len(v))
	case []byte:
		return checkLength(rule, len(v))
	case int32:
		inRange = holds(rule, int64(v))
	case int64:
		inRange = holds(rule, v)
	case uint32:
		inRange = holds(rule, int64(v))
	case uint64:
		inRange = v <= math.MaxInt64 && holds(rule, int64(v))
	case float32:
		inRange = holdsFloat(rule, float64(v))
	case float64:
		inRange = holdsFloat(rule, v)
	default:
		// No range is on the others: the package would have been refused.
	}
	if rule.GetHasRange() && !inRange {
		return fieldError("is out of range")
	}
	return nil
}

func holds(rule *kindv1alpha1.FieldRule, number int64) bool {
	return rule.GetMin() <= number && number <= rule.GetMax()
}

// holdsFloat is false for NaN. The bounds are exact, since a package with others is refused.
func holdsFloat(rule *kindv1alpha1.FieldRule, number float64) bool {
	return float64(rule.GetMin()) <= number && number <= float64(rule.GetMax())
}

func checkLength(rule *kindv1alpha1.FieldRule, length int) error {
	if uint64(length) < rule.GetMinBytes() {
		return fieldError("is too short")
	}
	if rule.GetMaxBytes() != 0 && uint64(length) > rule.GetMaxBytes() {
		return fieldError("is too long")
	}
	return nil
}
