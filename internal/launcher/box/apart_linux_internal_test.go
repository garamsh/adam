package box

import (
	"os/exec"
	"runtime"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
)

func TestApart_StartsWithAKeyringOfItsOwn(t *testing.T) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	own, err := unix.KeyctlGetKeyringID(unix.KEY_SPEC_SESSION_KEYRING, true)
	require.NoError(t, err)
	a, err := newApart()
	require.NoError(t, err)
	defer a.close()
	id, there := make(chan int, 1), exec.Command("true")
	a.work <- func() {
		of, _ := unix.KeyctlGetKeyringID(unix.KEY_SPEC_SESSION_KEYRING, false)
		id <- of
	}
	assert.NotEqual(t, own, <-id)
	require.NoError(t, a.start(there))
	require.NoError(t, there.Wait())
}
