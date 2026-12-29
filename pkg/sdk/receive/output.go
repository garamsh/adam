package receive

import (
	"errors"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/reflect/protoreflect"
	"google.golang.org/protobuf/types/dynamicpb"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
)

// Piece is a piece of an output that flows that passed the check.
type Piece struct {
	// RepeatKey is the key of the action that opened the output, and Sending the number of its
	// sending.
	RepeatKey string
	Sending   uint32
	// Position is where it begins, counted from the start of the output in the kind's unit.
	Position uint64
	// NextPosition is where it ends.
	NextPosition uint64
	// Data is the kind's message, serialized. It is empty in a last piece that holds nothing.
	Data []byte
	// Last says that no more pieces follow.
	Last bool
}

// Cut is an output that takes no more pieces and has to stop. The connection drops what it has taken
// and not applied, fills in how much it applied, and reports the end.
type Cut struct {
	// RepeatKey is the key of the action that opened the output, and Sending the number of its
	// sending.
	RepeatKey string
	Sending   uint32
	// End is how it ends, without the position.
	End *corev1alpha1.End
}

type outputKey struct {
	repeatKey string
	sending   uint32
}

func (k outputKey) cut(outcome corev1alpha1.Outcome, reason corev1alpha1.EndReason, message string) *Cut {
	end := &corev1alpha1.End{Outcome: outcome, Reason: reason, Message: message}
	return &Cut{RepeatKey: k.repeatKey, Sending: k.sending, End: end}
}

// output is an output that flows and has not ended.
type output struct {
	deviceNumber uint64
	epoch        uint64
	kind         *kind.Package
	piece        protoreflect.MessageDescriptor
	// next is where the next piece begins.
	next uint64
	// whole says that the last piece has come.
	whole bool
}

// CutOff says that the output is cut off, or its action cancelled: it takes no more pieces. It returns
// nil for one that is not open here.
func (r *Receiver) CutOff(repeatKey string, sending uint32) *Cut {
	key := outputKey{repeatKey, sending}
	if _, ok := r.outputs[key]; !ok {
		return nil
	}
	delete(r.outputs, key)
	return key.cut(corev1alpha1.Outcome_OUTCOME_CANCELLED, corev1alpha1.EndReason_END_REASON_CANCEL, "")
}

// Ended says that the connection reported the end of a sending, or that it was not started.
func (r *Receiver) Ended(repeatKey string, sending uint32) {
	delete(r.outputs, outputKey{repeatKey, sending})
}

// CheckPiece looks at a piece. Both results are nil for one of an output that is not open: its end is
// on the way. A Cut is of an output that ends with this piece, which is not applied.
func (r *Receiver) CheckPiece(take *pluginv1alpha1.TakePiece) (*Piece, *Cut) {
	key := outputKey{take.GetRepeatKey(), take.GetSending()}
	o, ok := r.outputs[key]
	if !ok {
		return nil, nil
	}
	piece := take.GetPiece()
	if err := o.look(piece); err != nil {
		delete(r.outputs, key)
		return nil, key.cut(corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_INVALID, err.Error())
	}
	o.next, o.whole = piece.GetNextPosition(), piece.GetLast()
	return &Piece{
		RepeatKey: key.repeatKey, Sending: key.sending,
		Position: piece.GetPosition(), NextPosition: piece.GetNextPosition(),
		Data: piece.GetData(), Last: piece.GetLast(),
	}, nil
}

func (o *output) look(piece *corev1alpha1.Piece) error {
	begins, ends := piece.GetPosition(), piece.GetNextPosition()
	switch {
	case piece == nil:
		return errors.New("the piece is not there")
	case o.whole:
		return errors.New("a piece came after the last")
	case begins != o.next:
		return errors.New("the piece does not begin where the one before it ended")
	case ends > begins:
		return checkKindMessage(o.kind, o.piece, piece.GetData())
	case !piece.GetLast() || ends < begins || len(piece.GetData()) > 0:
		return errors.New("the piece ends where it begins")
	default:
		return nil
	}
}

// opensAnOutput says whether the action is one that takes pieces, as far as the device is known.
func (r *Receiver) opensAnOutput(act *pluginv1alpha1.Act) bool {
	d, ok := r.devices[act.GetEnvelope().GetDeviceNumber()]
	content := &corev1alpha1.ActionContent{}
	if !ok || proto.Unmarshal(act.GetContent(), content) != nil {
		return false
	}
	action, ok := d.kind.Actions[content.GetType()]
	return ok && action.Piece != nil
}

// checkKindMessage looks at a message of the kind as it came: its form, its unknown parts and its
// limits.
func checkKindMessage(k *kind.Package, descriptor protoreflect.MessageDescriptor, b []byte) error {
	if err := scan(k, descriptor, b); err != nil {
		return err
	}
	message := dynamicpb.NewMessage(descriptor)
	if err := proto.Unmarshal(b, message); err != nil {
		return errCut
	}
	return checkMessage(k, message)
}
