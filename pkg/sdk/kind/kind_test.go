package kind_test

import (
	"os"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/encoding/protowire"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/runtime/protoimpl"
	"google.golang.org/protobuf/types/descriptorpb"

	kindv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/kind/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/proto/kindpkg"
)

func TestCommon(t *testing.T) {
	packages, err := kind.Common()
	require.NoError(t, err)

	tests := []struct {
		name    string
		actions []string
		streams []string
	}{
		{"adam.garam.sh/command/v1alpha1", []string{"start", "signal"}, []string{"output"}},
		{"adam.garam.sh/files/v1alpha1", []string{"read", "write", "remove", "list", "search"}, nil},
		{"adam.garam.sh/keyboard/v1alpha1", []string{"press", "release", "type"}, []string{"state"}},
		{"adam.garam.sh/microphone/v1alpha1", nil, []string{"sound"}},
		{"adam.garam.sh/monitor/v1alpha1", nil, []string{"picture"}},
		{"adam.garam.sh/pointer/v1alpha1", []string{"move", "press", "release", "click", "scroll"}, []string{"state"}},
		{"adam.garam.sh/speaker/v1alpha1", []string{"play"}, nil},
		{"adam.garam.sh/text/v1alpha1", []string{"say"}, nil},
		{"adam.garam.sh/tools/v1alpha1", []string{"call"}, []string{"tools"}},
	}
	require.Len(t, packages, len(tests))
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			p := packages[tt.name]
			require.NotNil(t, p)
			assert.Len(t, p.Version.GetDigest(), 32)
			for _, action := range tt.actions {
				assert.Contains(t, p.Actions, action)
			}
			assert.Len(t, p.Actions, len(tt.actions))
			for _, stream := range tt.streams {
				assert.Contains(t, p.Streams, stream)
			}
			assert.Len(t, p.Streams, len(tt.streams))
		})
	}
}

func TestParse_RefusesWhatIsNotOneKind(t *testing.T) {
	data, err := kindpkg.Files.ReadFile("command.v1alpha1.binpb")
	require.NoError(t, err)
	_, err = kind.Parse(data)
	require.NoError(t, err)

	tests := []struct {
		name   string
		change func(*descriptorpb.FileDescriptorSet)
	}{
		{"no file says that it is a kind", func(set *descriptorpb.FileDescriptorSet) {
			for _, file := range set.File {
				if proto.HasExtension(file.Options, kindv1alpha1.E_Kind) {
					proto.ClearExtension(file.Options, kindv1alpha1.E_Kind)
				}
			}
		}},
		{"a name without a domain", func(set *descriptorpb.FileDescriptorSet) {
			for _, file := range set.File {
				if proto.HasExtension(file.Options, kindv1alpha1.E_Kind) {
					proto.SetExtension(file.Options, kindv1alpha1.E_Kind, &kindv1alpha1.KindRule{Name: "command"})
				}
			}
		}},
		{"an import is missing", func(set *descriptorpb.FileDescriptorSet) { set.File = set.File[1:] }},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			set := &descriptorpb.FileDescriptorSet{}
			require.NoError(t, proto.Unmarshal(data, set))
			tt.change(set)
			changed, err := proto.Marshal(set)
			require.NoError(t, err)
			_, err = kind.Parse(changed)
			assert.ErrorIs(t, err, kind.ErrNotAPackage)
		})
	}
}

func TestParse_RefusesALimitThatNoReceiverWouldHold(t *testing.T) {
	data, err := os.ReadFile("../receive/testdata/arm.binpb")
	require.NoError(t, err)
	// parse gives the field of the message Turn the rule and reads the package.
	parse := func(name string, rule *kindv1alpha1.FieldRule) error {
		set := &descriptorpb.FileDescriptorSet{}
		require.NoError(t, proto.Unmarshal(data, set))
		found := false
		for _, file := range set.File {
			for _, message := range file.MessageType {
				for _, field := range message.Field {
					if message.GetName() == "Turn" && field.GetName() == name {
						field.Options = &descriptorpb.FieldOptions{}
						proto.SetExtension(field.Options, kindv1alpha1.E_Field, rule)
						found = true
					}
				}
			}
		}
		require.True(t, found)
		changed, err := proto.Marshal(set)
		require.NoError(t, err)
		_, err = kind.Parse(changed)
		return err
	}
	later := &kindv1alpha1.FieldRule{}
	later.ProtoReflect().SetUnknown([]byte{0x40, 0x01})

	const exact = 1 << 53
	tests := []struct {
		name  string
		field string
		rule  *kindv1alpha1.FieldRule
		held  bool
	}{
		{"a range of a number", "turns", &kindv1alpha1.FieldRule{HasRange: true, Min: -1, Max: 1}, true},
		{"a range of a double", "speed", &kindv1alpha1.FieldRule{HasRange: true, Min: -exact, Max: exact}, true},
		{"a length", "notes", &kindv1alpha1.FieldRule{MinBytes: 2, MaxBytes: 2, MaxItems: 1}, true},
		{"entries of a map", "named", &kindv1alpha1.FieldRule{MaxItems: 1}, true},
		{"a message that is needed", "lead", &kindv1alpha1.FieldRule{Required: true}, true},
		{"a range of a text", "notes", &kindv1alpha1.FieldRule{HasRange: true, Max: 1}, false},
		{"a range of a message", "lead", &kindv1alpha1.FieldRule{HasRange: true, Max: 1}, false},
		{"a range of a map", "named", &kindv1alpha1.FieldRule{HasRange: true, Max: 1}, false},
		{"a range that holds nothing", "turns", &kindv1alpha1.FieldRule{HasRange: true, Min: 2, Max: 1}, false},
		{"a largest number alone", "turns", &kindv1alpha1.FieldRule{Max: 1}, false},
		{"a smallest number alone", "turns", &kindv1alpha1.FieldRule{Min: 1}, false},
		{"a range past a double", "speed", &kindv1alpha1.FieldRule{HasRange: true, Max: exact + 1}, false},
		{"a range past a float", "force", &kindv1alpha1.FieldRule{HasRange: true, Min: -exact - 1}, false},
		{"a longest number", "turns", &kindv1alpha1.FieldRule{MaxBytes: 1}, false},
		{"a shortest number", "turns", &kindv1alpha1.FieldRule{MinBytes: 1}, false},
		{"a length that nothing has", "notes", &kindv1alpha1.FieldRule{MinBytes: 2, MaxBytes: 1}, false},
		{"entries of a number", "turns", &kindv1alpha1.FieldRule{MaxItems: 1}, false},
		{"a limit of a later release", "turns", later, false},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			err := parse(tt.field, tt.rule)
			if tt.held {
				require.NoError(t, err)
				return
			}
			require.ErrorIs(t, err, kind.ErrNotAPackage)
			assert.ErrorContains(t, err, "Turn."+tt.field)
		})
	}
}

func TestParse_AnActionThatTakesPieces(t *testing.T) {
	data, err := os.ReadFile("../receive/testdata/arm.binpb")
	require.NoError(t, err)
	arm, err := kind.Parse(data)
	require.NoError(t, err)
	require.NotNil(t, arm.Actions["follow"].Piece)
	assert.Equal(t, "Targets", string(arm.Actions["follow"].Piece.Name()))
	assert.Nil(t, arm.Actions["move"].Piece)

	tests := []struct {
		name, piece, unit string
	}{
		{"a piece without a unit", "acme.arm.v1alpha1.Targets", ""},
		{"a unit without a piece", "", "targets"},
		{"a piece that is not there", "acme.arm.v1alpha1.Aims", "targets"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			set := &descriptorpb.FileDescriptorSet{}
			require.NoError(t, proto.Unmarshal(data, set))
			for _, file := range set.File {
				for _, message := range file.MessageType {
					if message.GetName() == "Follow" {
						rule := &kindv1alpha1.ActionRule{Type: "follow", Piece: tt.piece, PositionUnit: tt.unit}
						proto.SetExtension(message.Options, kindv1alpha1.E_Action, rule)
					}
				}
			}
			changed, err := proto.Marshal(set)
			require.NoError(t, err)
			_, err = kind.Parse(changed)
			assert.ErrorIs(t, err, kind.ErrNotAPackage)
		})
	}
}

func TestParse_RefusesARuleWithAPartThatThisReleaseDoesNotKnow(t *testing.T) {
	data, err := os.ReadFile("../receive/testdata/arm.binpb")
	require.NoError(t, err)
	number := func(number protowire.Number) func(proto.Message) {
		return func(rule proto.Message) {
			rule.ProtoReflect().SetUnknown(protowire.AppendVarint(protowire.AppendTag(nil, number, protowire.VarintType), 1))
		}
	}

	tests := []struct {
		name   string
		option *protoimpl.ExtensionInfo
		change func(proto.Message)
		says   string
	}{
		{"nothing more", kindv1alpha1.E_Kind, func(proto.Message) {}, ""},
		{"a field of the kind", kindv1alpha1.E_Kind, number(4), "KindRule with parts that this release does not know: #4"},
		{"a field of an action", kindv1alpha1.E_Action, number(12), "ActionRule with parts that this release does not know: #12"},
		{"a field of a stream", kindv1alpha1.E_Stream, number(4), "StreamRule with parts that this release does not know: #4"},
		{"a field of a limit", kindv1alpha1.E_Field, number(8), "FieldRule with parts that this release does not know: #8"},
		{"a value of an action", kindv1alpha1.E_Action, func(rule proto.Message) { rule.(*kindv1alpha1.ActionRule).Lasting = 9 }, "ActionRule with parts that this release does not know: lasting=9"},
		{"a value of a stream", kindv1alpha1.E_Stream, func(rule proto.Message) { rule.(*kindv1alpha1.StreamRule).Delivery = 9 }, "StreamRule with parts that this release does not know: delivery=9"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			set := &descriptorpb.FileDescriptorSet{}
			require.NoError(t, proto.Unmarshal(data, set))
			changed := false
			change := func(options proto.Message) {
				if !changed && proto.HasExtension(options, tt.option) {
					rule := proto.GetExtension(options, tt.option).(proto.Message)
					tt.change(rule)
					proto.SetExtension(options, tt.option, rule)
					changed = true
				}
			}
			for _, file := range set.File {
				if tt.option == kindv1alpha1.E_Kind {
					change(file.Options)
					continue
				}
				for _, message := range file.MessageType {
					if tt.option != kindv1alpha1.E_Field {
						change(message.Options)
						continue
					}
					for _, field := range message.Field {
						change(field.Options)
					}
				}
			}
			require.True(t, changed)
			newer, err := proto.Marshal(set)
			require.NoError(t, err)
			_, err = kind.Parse(newer)
			if tt.says == "" {
				require.NoError(t, err)
				return
			}
			require.ErrorIs(t, err, kind.ErrNotAPackage)
			assert.ErrorContains(t, err, tt.says)
		})
	}
}
