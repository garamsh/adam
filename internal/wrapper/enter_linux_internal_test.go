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
