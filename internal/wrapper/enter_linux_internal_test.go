package wrapper

import (
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestEnough_TakesNoLandlockThatLeavesAbstractSocketsAndSignalsOpen(t *testing.T) {
	t.Parallel()
	// The versions of Linux 6.10 and 6.12.
	require.ErrorContains(t, enough(5), "Linux 6.12")
	assert.NoError(t, enough(6))
}

func TestAllUsers_IsTheFirstNamespaceAlone(t *testing.T) {
	t.Parallel()
	assert.True(t, allUsers("         0          0 4294967295\n"))
	// A Pod with hostUsers: false, and a container of these tests.
	assert.False(t, allUsers("         0     131072      65536\n"))
	assert.False(t, allUsers("      1001       1001          1\n"))
	assert.False(t, allUsers("         0          0          1\n         1     100000      65536\n"))
}
