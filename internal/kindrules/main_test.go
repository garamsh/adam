package main

import (
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/descriptorpb"

	kindv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/kind/v1alpha1"
	"github.com/garamsh/adam/proto/kindpkg"
)

const file = "adam/command/v1alpha1/command.proto"

func command(t *testing.T) (*descriptorpb.FileDescriptorSet, *descriptorpb.FileDescriptorProto) {
	t.Helper()
	data, err := kindpkg.Files.ReadFile("command.v1alpha1.binpb")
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

func TestChanges_FindsARuleThatChanged(t *testing.T) {
	tests := []struct {
		name   string
		change func(*testing.T, *descriptorpb.FileDescriptorProto)
		want   string
	}{
		{"an action becomes safe to repeat", func(t *testing.T, f *descriptorpb.FileDescriptorProto) {
			actionRule(message(t, f, "Start")).SafeToRepeat = true
		}, "adam.command.v1alpha1.Start"},
		{"an action has no rule any more", func(t *testing.T, f *descriptorpb.FileDescriptorProto) {
			proto.ClearExtension(message(t, f, "Start").GetOptions(), kindv1alpha1.E_Action)
		}, "adam.command.v1alpha1.Start"},
		{"a stream is delivered in another way", func(t *testing.T, f *descriptorpb.FileDescriptorProto) {
			streamRule(message(t, f, "Output")).Delivery = kindv1alpha1.DeliveryClass_DELIVERY_CLASS_LOG
		}, "adam.command.v1alpha1.Output"},
		{"a field takes less", func(t *testing.T, f *descriptorpb.FileDescriptorProto) {
			fieldRule(message(t, f, "Start").GetField()[0]).MaxBytes = 1
		}, "adam.command.v1alpha1.Start.script"},
		{"the kind has other values", func(_ *testing.T, f *descriptorpb.FileDescriptorProto) {
			proto.GetExtension(f.GetOptions(), kindv1alpha1.E_Kind).(*kindv1alpha1.KindRule).Values = ""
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

func TestChanges_LetsAnAdditionPass(t *testing.T) {
	before, old := command(t)
	after, f := command(t)
	assert.Empty(t, changes(before, after))

	proto.GetExtension(f.GetOptions(), kindv1alpha1.E_Kind).(*kindv1alpha1.KindRule).Minor++
	old.MessageType = old.GetMessageType()[1:]
	assert.Empty(t, changes(before, after))
}
