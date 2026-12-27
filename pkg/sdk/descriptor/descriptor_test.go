//go:build unix

package descriptor_test

import (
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

func TestReader_OpenFilesArriveWithTheirMessage(t *testing.T) {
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
	read, write, err := os.Pipe()
	require.NoError(t, err)
	defer read.Close()

	require.NoError(t, descriptor.Write(ends[0], &launcherv1alpha1.CoreToLauncher{Id: 1}))
	require.NoError(t, descriptor.Write(ends[0], &launcherv1alpha1.CoreToLauncher{Id: 2}, write))
	require.NoError(t, write.Close())
	require.NoError(t, ends[0].Close())

	r := descriptor.NewReader(ends[1])
	message := &launcherv1alpha1.CoreToLauncher{}
	for want := range uint64(2) {
		require.NoError(t, r.Next(message))
		assert.Equal(t, want+1, message.GetId())
	}
	require.ErrorIs(t, r.Next(message), io.EOF)

	file := r.TakeFile()
	require.NotNil(t, file)
	assert.Nil(t, r.TakeFile())
	_, err = file.WriteString("x")
	require.NoError(t, err)
	require.NoError(t, file.Close())
	got, err := io.ReadAll(read)
	require.NoError(t, err)
	assert.Equal(t, "x", string(got))
}
