package files_test

import (
	"errors"
	"os"
	"strings"
	"testing"
	"time"
	"unsafe"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"

	filesv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1alpha1"
)

// The requests of userfaultfd, from linux/userfaultfd.h.
const (
	uffdAPI      = 0xc018aa3f
	uffdRegister = 0xc020aa00
	uffdCopy     = 0xc028aa03
)

// halfWrite starts one write of `b`s over the whole file and holds it inside the kernel when half of it is
// copied: the second half of its buffer is not there until finish puts it there. It takes the right to
// use userfaultfd, which root has.
func halfWrite(t *testing.T, path string, size int) (finish func()) {
	t.Helper()
	fd, _, errno := unix.Syscall(unix.SYS_USERFAULTFD, unix.O_CLOEXEC, 0, 0)
	if errors.Is(errno, unix.EPERM) {
		t.Skip("userfaultfd takes root here")
	}
	require.Zero(t, errno)
	t.Cleanup(func() { _ = unix.Close(int(fd)) })
	ioctl := func(request uintptr, argument unsafe.Pointer) {
		_, _, errno := unix.Syscall(unix.SYS_IOCTL, fd, request, uintptr(argument))
		require.Zero(t, errno)
	}
	api := struct{ api, features, ioctls uint64 }{api: 0xaa}
	ioctl(uffdAPI, unsafe.Pointer(&api))
	buffer, err := unix.Mmap(-1, 0, size, unix.PROT_READ|unix.PROT_WRITE, unix.MAP_PRIVATE|unix.MAP_ANONYMOUS)
	require.NoError(t, err)
	require.NoError(t, unix.Madvise(buffer, unix.MADV_NOHUGEPAGE))
	second := uint64(uintptr(unsafe.Pointer(&buffer[size/2])))
	register := struct{ start, length, mode, ioctls uint64 }{start: second, length: uint64(size / 2), mode: 1}
	ioctl(uffdRegister, unsafe.Pointer(&register))
	copy(buffer, strings.Repeat("b", size/2))

	file, err := os.OpenFile(path, os.O_WRONLY, 0)
	require.NoError(t, err)
	wrote := make(chan int)
	go func() {
		n, _ := file.WriteAt(buffer, 0)
		wrote <- n
	}()
	var fault [32]byte
	_, err = unix.Read(int(fd), fault[:])
	require.NoError(t, err)

	return func() {
		rest := []byte(strings.Repeat("b", size/2))
		given := struct {
			to, from, length, mode uint64
			copied                 int64
		}{to: second, from: uint64(uintptr(unsafe.Pointer(&rest[0]))), length: uint64(size / 2)}
		ioctl(uffdCopy, unsafe.Pointer(&given))
		assert.Equal(t, size, <-wrote)
		assert.NoError(t, file.Close())
		assert.NoError(t, unix.Munmap(buffer))
	}
}

func TestFiles_ChangeNothingFromAHalfOfAWrite(t *testing.T) {
	const size = 4 << 20
	old, whole := strings.Repeat("a", size), strings.Repeat("b", size)
	half := whole[:size/2] + old[size/2:]
	for name, change := range map[string]func(d desk) error{
		"write": func(d desk) error {
			_, err := d.Write("k", from(half, toNew("f", "mine")))
			return err
		},
		"remove": func(d desk) error {
			_, err := d.Remove(&filesv1alpha1.Remove{Path: "f", Digest: digest(half)})
			return err
		},
	} {
		t.Run(name, func(t *testing.T) {
			d := newDesk(t)
			put(t, d.work+"/f", old)
			finish := halfWrite(t, d.work+"/f", size)

			end, err := d.Read(&filesv1alpha1.Read{Path: "f"})
			require.NoError(t, err)
			assert.True(t, half == string(end.GetContent()), "the read sees the half")
			assert.Equal(t, digest(half), end.GetDigest())

			changed := make(chan error)
			go func() { changed <- change(d) }()
			select {
			case err := <-changed:
				finish()
				require.FailNow(t, "the change did not wait for the write", "%v", err)
			case <-time.After(300 * time.Millisecond):
			}
			finish()
			assert.Equal(t, otherContent, reason(t, <-changed).GetReason())
			assert.True(t, whole == holds(t, d.work+"/f"), "what the other wrote is there")
		})
	}
}
