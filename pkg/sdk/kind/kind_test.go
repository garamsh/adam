package kind_test

import (
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"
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
