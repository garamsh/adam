//go:build unix

package descriptor_test

import (
	"io"
	"net"
	"os"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"

	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
)

func pair(t *testing.T) (*net.UnixConn, *net.UnixConn) {
	t.Helper()
	numbers, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
	require.NoError(t, err)
	var ends [2]*net.UnixConn
	for i, number := range numbers {
		file := os.NewFile(uintptr(number), "socket")
		conn, err := net.FileConn(file)
		require.NoError(t, err)
		require.NoError(t, file.Close())
		ends[i] = conn.(*net.UnixConn)
		t.Cleanup(func() { _ = conn.Close() })
	}
	return ends[0], ends[1]
}

func pipe(t *testing.T) (*os.File, *os.File) {
	t.Helper()
	read, write, err := os.Pipe()
	require.NoError(t, err)
	t.Cleanup(func() { _ = read.Close() })
	return read, write
}

func TestReader_OpenFilesArriveWithTheirMessageAndInItsOrder(t *testing.T) {
	ours, theirs := pair(t)
	// By the message they go with.
	words := [][]string{{"main", "halt"}, nil, {"other"}}
	var reads []*os.File
	for i, some := range words {
		var writes []*os.File
		for range some {
			read, write := pipe(t)
			reads, writes = append(reads, read), append(writes, write)
		}
		require.NoError(t, descriptor.Write(ours, &launcherv1alpha1.CoreToLauncher{Id: uint64(i) + 1}, writes...))
		for _, write := range writes {
			require.NoError(t, write.Close())
		}
	}
	require.NoError(t, ours.Close())

	r := descriptor.NewReader(theirs)
	message := &launcherv1alpha1.CoreToLauncher{}
	for i, some := range words {
		files, err := r.Next(message)
		require.NoError(t, err)
		assert.Equal(t, uint64(i)+1, message.GetId())
		require.Len(t, files, len(some))
		for j, file := range files {
			flags, err := unix.FcntlInt(file.Fd(), unix.F_GETFD, 0)
			require.NoError(t, err)
			assert.NotZero(t, flags&unix.FD_CLOEXEC, "a child process would inherit it")
			_, err = file.WriteString(some[j])
			require.NoError(t, err)
			require.NoError(t, file.Close())
		}
	}
	_, err := r.Next(message)
	require.ErrorIs(t, err, io.EOF)
	for i, word := range []string{"main", "halt", "other"} {
		got, err := io.ReadAll(reads[i])
		require.NoError(t, err)
		assert.Equal(t, word, string(got))
	}
}

func TestReader_OpenFilesThatDoNotFitEndTheConnection(t *testing.T) {
	frame := []byte{0, 0, 0, 2, 0x08, 0x01}
	tests := []struct {
		name string
		// before is how much of the frame goes ahead of the open files.
		before int
		files  int
		fails  bool
	}{
		{"as many as go with a frame", 0, descriptor.MaxFiles, false},
		{"more than go with a frame", 0, descriptor.MaxFiles + 1, true},
		{"inside a frame", 4, 1, true},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			ours, theirs := pair(t)
			read, write := pipe(t)
			numbers := make([]int, tt.files)
			for i := range numbers {
				numbers[i] = int(write.Fd())
			}
			_, err := ours.Write(frame[:tt.before])
			require.NoError(t, err)
			_, _, err = ours.WriteMsgUnix(frame[tt.before:], syscall.UnixRights(numbers...), nil)
			require.NoError(t, err)
			require.NoError(t, write.Close())

			r := descriptor.NewReader(theirs)
			files, err := r.Next(&launcherv1alpha1.CoreToLauncher{})
			if !tt.fails {
				require.NoError(t, err)
				assert.Len(t, files, tt.files)
				return
			}
			require.ErrorContains(t, err, "open files")
			assert.Empty(t, files)
			// The end of the pipe says that none of them is still open here.
			require.NoError(t, read.SetReadDeadline(time.Now().Add(5*time.Second)))
			_, err = io.ReadAll(read)
			require.NoError(t, err)
			_, err = ours.Write(frame)
			require.Error(t, err)
			_, err = r.Next(&launcherv1alpha1.CoreToLauncher{})
			require.Error(t, err)
		})
	}
}
