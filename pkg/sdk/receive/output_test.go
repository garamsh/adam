package receive_test

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/reflect/protoreflect"
	"google.golang.org/protobuf/types/dynamicpb"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

type flowStep struct {
	Do           string
	Type         string
	Step         uint32
	DeviceNumber uint64 `json:"device_number"`
	Epoch        uint64
	Sending      uint32
	Position     uint64
	To           uint64
	Angles       []int32
	Extra        string
	Repeat       int
	Last         bool
	Want         string
}

// UnmarshalJSON fills in what a step leaves out, as testdata/README.md says.
func (s *flowStep) UnmarshalJSON(data []byte) error {
	type plain flowStep
	p := plain{Type: "follow", Step: 20, DeviceNumber: 1, Epoch: 5, Sending: 1, Repeat: 1}
	if err := json.Unmarshal(data, &p); err != nil {
		return err
	}
	*s = flowStep(p)
	return nil
}

func TestCheckPiece_GoesAsTheFileSays(t *testing.T) {
	data, err := os.ReadFile("testdata/arm.binpb")
	require.NoError(t, err)
	arm, err := kind.Parse(data)
	require.NoError(t, err)
	data, err = os.ReadFile("testdata/outputs.json")
	require.NoError(t, err)
	var flows []struct {
		Name  string
		Steps []flowStep
	}
	require.NoError(t, json.Unmarshal(data, &flows))
	require.NotEmpty(t, flows)

	for _, flow := range flows {
		t.Run(flow.Name, func(t *testing.T) {
			r := receive.New("run")
			r.Add(1, "desk.arm", arm, 5)
			for number, step := range flow.Steps {
				assert.Equal(t, step.Want, step.does(t, r, arm), "step %d", number)
			}
		})
	}
}

func (s *flowStep) does(t *testing.T, r *receive.Receiver, arm *kind.Package) string {
	t.Helper()
	const nothing = "nothing"
	cuts := func(cuts ...*receive.Cut) string {
		var names []string
		for _, cut := range cuts {
			if cut != nil {
				names = append(names, nameOf(cut.End))
			}
		}
		if len(names) == 0 {
			return nothing
		}
		return strings.Join(names, ", ")
	}
	switch s.Do {
	case "act":
		_, report := r.Check(s.act(t, arm), 1000)
		if report == nil {
			return "taken"
		}
		return nameOf(report.GetEnded())
	case "piece", "no piece":
		take := &pluginv1alpha1.TakePiece{RepeatKey: "k-1", Sending: s.Sending}
		if s.Do == "piece" {
			take.Piece = s.piece(t, arm)
		}
		piece, cut := r.CheckPiece(take)
		if piece == nil {
			return cuts(cut)
		}
		assert.Equal(t, &receive.Piece{
			RepeatKey: "k-1", Sending: s.Sending, Position: s.Position, NextPosition: s.To,
			Data: take.GetPiece().GetData(), Last: s.Last,
		}, piece)
		return "taken"
	case "pieces":
		for position := s.Position; position < s.To; position++ {
			piece, _ := r.CheckPiece(&pluginv1alpha1.TakePiece{RepeatKey: "k-1", Sending: s.Sending, Piece: &corev1alpha1.Piece{
				Position: position, NextPosition: position + 1, Data: []byte{0x0a, 1, 2},
			}})
			require.NotNil(t, piece)
		}
		return "taken"
	case "cut off":
		return cuts(r.CutOff("k-1", s.Sending))
	case "release":
		return cuts(r.Release(&pluginv1alpha1.Release{DeviceNumbers: []uint64{s.DeviceNumber}, Epoch: s.Epoch})...)
	case "hand over":
		return cuts(r.Release(&pluginv1alpha1.Release{DeviceNumbers: []uint64{s.DeviceNumber}, Epoch: s.Epoch, HandedOver: true})...)
	case "halt":
		return cuts(r.Halt(s.Epoch)...)
	case "cancel":
		r.Cancelled("k-1", s.Sending)
	case "forget":
		r.Forget("k-1")
	case "erase":
		return cuts(r.Erase("k-")...)
	case "erase another":
		return cuts(r.Erase("o-")...)
	case "reached":
		r.Reached("k-1", s.Sending, s.To)
	case "remove":
		r.Remove(s.DeviceNumber)
	case "ended":
		r.Ended("k-1", s.Sending)
	default:
		require.Fail(t, "no such step", s.Do)
	}
	return nothing
}

func nameOf(end *corev1alpha1.End) string {
	type pair struct {
		outcome corev1alpha1.Outcome
		reason  corev1alpha1.EndReason
	}
	names := map[pair]string{
		{corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_INVALID}:        "invalid",
		{corev1alpha1.Outcome_OUTCOME_CANCELLED, corev1alpha1.EndReason_END_REASON_HALT}:        "halted",
		{corev1alpha1.Outcome_OUTCOME_CANCELLED, corev1alpha1.EndReason_END_REASON_CANCEL}:      "cancelled",
		{corev1alpha1.Outcome_OUTCOME_CANCELLED, corev1alpha1.EndReason_END_REASON_SENDER_GONE}: "sender gone",
	}
	name := names[pair{end.GetOutcome(), end.GetReason()}]
	if end != nil && end.Position != nil {
		return fmt.Sprintf("%s at %d", name, end.GetPosition())
	}
	return name
}

func (s *flowStep) act(t *testing.T, arm *kind.Package) *pluginv1alpha1.Act {
	t.Helper()
	arguments := dynamicpb.NewMessage(arm.Actions[s.Type].Arguments)
	if s.Type == "follow" {
		arguments.Set(arguments.Descriptor().Fields().ByName("step"), protoreflect.ValueOfUint32(s.Step))
	}
	data, err := proto.Marshal(arguments)
	require.NoError(t, err)
	content, err := proto.Marshal(&corev1alpha1.ActionContent{Device: "desk.arm", Type: s.Type, Arguments: data})
	require.NoError(t, err)
	return &pluginv1alpha1.Act{Content: content, Envelope: &pluginv1alpha1.Envelope{
		RunId: "run", DeviceNumber: s.DeviceNumber, Epoch: s.Epoch, ExpiresNs: 2000, RepeatKey: "k-1", Sending: s.Sending,
	}}
}

func (s *flowStep) piece(t *testing.T, arm *kind.Package) *corev1alpha1.Piece {
	t.Helper()
	targets := dynamicpb.NewMessage(arm.Actions["follow"].Piece)
	angles := targets.Mutable(targets.Descriptor().Fields().ByName("angles")).List()
	for _, angle := range s.Angles {
		angles.Append(protoreflect.ValueOfInt32(angle))
	}
	data, err := proto.Marshal(targets)
	require.NoError(t, err)
	extra, err := hex.DecodeString(s.Extra)
	require.NoError(t, err)
	return &corev1alpha1.Piece{
		Position: s.Position, NextPosition: s.To, Data: append(data, bytes.Repeat(extra, s.Repeat)...), Last: s.Last,
	}
}
