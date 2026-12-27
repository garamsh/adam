//go:build unix

package descriptor_test

import (
	"errors"
	"io"
	"net"
	"os"
	"syscall"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
)

func TestReader_OpenFilesArriveWithTheirMessageAndInItsOrder(t *testing.T) {
	numbers, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
	require.NoError(t, err)
	var ends [2]*net.UnixConn
	for i, number := range numbers {
		file := os.NewFile(uintptr(number), "socket")
		conn, err := net.FileConn(file)
		require.NoError(t, err)
		require.NoError(t, file.Close())
		ends[i] = conn.(*net.UnixConn)
	}
	defer ends[1].Close()
	words := [2]string{"main", "halt"}
	var reads, writes [2]*os.File
	for i := range words {
		reads[i], writes[i], err = os.Pipe()
		require.NoError(t, err)
		defer reads[i].Close()
	}

	require.NoError(t, descriptor.Write(ends[0], &launcherv1alpha1.CoreToLauncher{Id: 1}))
	require.NoError(t, descriptor.Write(ends[0], &launcherv1alpha1.CoreToLauncher{Id: 2}, writes[0], writes[1]))
	require.NoError(t, errors.Join(writes[0].Close(), writes[1].Close()))
	require.NoError(t, ends[0].Close())

	r := descriptor.NewReader(ends[1])
	message := &launcherv1alpha1.CoreToLauncher{}
	for want := range uint64(2) {
		require.NoError(t, r.Next(message))
		assert.Equal(t, want+1, message.GetId())
	}
	require.ErrorIs(t, r.Next(message), io.EOF)

	for _, word := range words {
		file := r.TakeFile()
		require.NotNil(t, file)
		_, err = file.WriteString(word)
		require.NoError(t, err)
		require.NoError(t, file.Close())
	}
	for i, word := range words {
		got, err := io.ReadAll(reads[i])
		require.NoError(t, err)
		assert.Equal(t, word, string(got))
	}
	assert.Nil(t, r.TakeFile())
}
