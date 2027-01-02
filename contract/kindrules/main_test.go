package main

import (
	"os"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/descriptorpb"

	kindv1beta2 "github.com/garamsh/adam/sdk/go/contract/adam/kind/v1beta2"
)

const file = "adam/command/v1beta2/command.proto"

func command(t *testing.T) (*descriptorpb.FileDescriptorSet, *descriptorpb.FileDescriptorProto) {
	t.Helper()
	data, err := os.ReadFile("../kinds/packages/command.v1beta2.binpb")
	require.NoError(t, err)
	set := &descriptorpb.FileDescriptorSet{}
	require.NoError(t, proto.Unmarshal(data, set))
	for _, f := range set.GetFile() {
		if f.GetName() == file {
			return set, f
		}
	}
	require.Fail(t, "the package does not hold "+file)
	return nil, nil
}

func message(t *testing.T, f *descriptorpb.FileDescriptorProto, name string) *descriptorpb.DescriptorProto {
	t.Helper()
	for _, m := range f.GetMessageType() {
		if m.GetName() == name {
			return m
		}
	}
	require.Fail(t, "no message "+name)
	return nil
}

func startRule(t *testing.T, f *descriptorpb.FileDescriptorProto) *kindv1beta2.ActionRule {
	t.Helper()
	rule, ok := proto.GetExtension(message(t, f, "Start").GetOptions(), kindv1beta2.E_Action).(*kindv1beta2.ActionRule)
	require.True(t, ok)
	return rule
}

func TestChanges_FindsARuleThatChanged(t *testing.T) {
	tests := []struct {
		name   string
		change func(*testing.T, *descriptorpb.FileDescriptorProto)
		want   string
	}{
		{"an action becomes safe to repeat", func(t *testing.T, f *descriptorpb.FileDescriptorProto) {
			startRule(t, f).SafeToRepeat = true
		}, "adam.command.v1beta2.Start"},
		{"an action has no rule any more", func(t *testing.T, f *descriptorpb.FileDescriptorProto) {
			proto.ClearExtension(message(t, f, "Start").GetOptions(), kindv1beta2.E_Action)
		}, "adam.command.v1beta2.Start"},
		{"a message becomes a stream", func(t *testing.T, f *descriptorpb.FileDescriptorProto) {
			proto.SetExtension(message(t, f, "Start").GetOptions(), kindv1beta2.E_Stream,
				&kindv1beta2.StreamRule{Delivery: kindv1beta2.DeliveryClass_DELIVERY_CLASS_LOG})
		}, "adam.command.v1beta2.Start"},
		{"a field takes less", func(t *testing.T, f *descriptorpb.FileDescriptorProto) {
			proto.GetExtension(message(t, f, "Start").GetField()[0].GetOptions(), kindv1beta2.E_Field).(*kindv1beta2.FieldRule).MaxBytes = 1
		}, "adam.command.v1beta2.Start.script"},
		{"the kind has other values", func(_ *testing.T, f *descriptorpb.FileDescriptorProto) {
			proto.GetExtension(f.GetOptions(), kindv1beta2.E_Kind).(*kindv1beta2.KindRule).Values = ""
		}, "the kind"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			before, _ := command(t)
			after, f := command(t)
			tt.change(t, f)
			found := changes(before, after)
			require.Len(t, found, 1)
			assert.Contains(t, found[0], file+": the rule of "+tt.want+" was {")
		})
	}
}

func TestChanges_LetsADescriptionChange(t *testing.T) {
	before, _ := command(t)
	after, f := command(t)
	startRule(t, f).Description = "Other words."

	assert.Empty(t, changes(before, after))
}

func TestChanges_LetsAnAdditionPass(t *testing.T) {
	before, old := command(t)
	after, f := command(t)
	assert.Empty(t, changes(before, after))

	proto.GetExtension(f.GetOptions(), kindv1beta2.E_Kind).(*kindv1beta2.KindRule).Minor++
	old.MessageType = old.GetMessageType()[1:]
	assert.Empty(t, changes(before, after))
}
