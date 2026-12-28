package launcher

import (
	"os"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

func TestForgetUnit_GivesUpItsLockWhileAnotherStillHasTheFile(t *testing.T) {
	t.Parallel()
	l := &service{machine: machine{folder: t.TempDir()}, units: map[string]*os.File{}}
	require.NoError(t, l.CheckUnit("arm", pluginv1alpha1.Reach_REACH_THIS_MACHINE))
	// A process that is being started has each file of the launcher like this one.
	copied, err := unix.FcntlInt(l.units["arm"].Fd(), unix.F_DUPFD_CLOEXEC, 0)
	require.NoError(t, err)
	t.Cleanup(func() { _ = unix.Close(copied) })
	_, err = l.machine.brainWithKey()
	require.ErrorIs(t, err, errOutsideHere, "the control")

	l.ForgetUnit("arm")

	key, err := l.machine.brainWithKey()
	assert.NoError(t, err)
	if err == nil {
		assert.NoError(t, key.Close())
	}
}
