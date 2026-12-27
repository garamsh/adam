package frame_test

import (
	"bytes"
	"io"
	"testing"
	"testing/iotest"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

func TestRead_PutsAMessageTogetherHoweverItsBytesAreCut(t *testing.T) {
	var b bytes.Buffer
	require.NoError(t, frame.Write(&b, &pluginv1alpha1.Ping{Number: 7, NowNs: 1 << 60}))
	require.NoError(t, frame.Write(&b, &pluginv1alpha1.Ping{}))

	r := iotest.OneByteReader(&b)
	got := &pluginv1alpha1.Ping{}
	require.NoError(t, frame.Read(r, got))
	assert.Equal(t, uint64(7), got.GetNumber())
	assert.Equal(t, int64(1)<<60, got.GetNowNs())
	require.NoError(t, frame.Read(r, got))
	assert.Zero(t, got.GetNumber())
	assert.ErrorIs(t, frame.Read(r, got), io.EOF)
}

func TestReadAtMost_ReadsNothingOfAMessageOverItsLimit(t *testing.T) {
	var b bytes.Buffer
	require.NoError(t, frame.Write(&b, &pluginv1alpha1.Ping{Number: 7}))
	size := uint32(b.Len() - 4)
	whole := b.Bytes()

	got := &pluginv1alpha1.Ping{}
	require.NoError(t, frame.ReadAtMost(bytes.NewReader(whole), got, size))
	assert.Equal(t, uint64(7), got.GetNumber())
	left := bytes.NewReader(whole)
	require.ErrorIs(t, frame.ReadAtMost(left, got, size-1), frame.ErrTooLong)
	assert.EqualValues(t, size, left.Len())
}

func TestRead_RefusesWhatIsNotAWholeFrame(t *testing.T) {
	tests := []struct {
		name string
		data []byte
		want error
	}{
		{"one byte over the limit", []byte{1, 0, 0, 1}, frame.ErrTooLong},
		{"at the limit, and cut", []byte{1, 0, 0, 0}, io.ErrUnexpectedEOF},
		{"a cut length", []byte{0, 0}, io.ErrUnexpectedEOF},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			assert.ErrorIs(t, frame.Read(bytes.NewReader(tt.data), &pluginv1alpha1.Ping{}), tt.want)
		})
	}
}
