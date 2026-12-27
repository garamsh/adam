//go:build stoppoints && linux

package brain_test

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/brain"
)

// Not parallel: it changes what the stop points of the whole package do.
func TestTheBrainStopsAtTheVisitOfAPointThatTheFileNames(t *testing.T) {
	path := filepath.Join(t.TempDir(), "stop-at")
	stopped := 0
	brain.StopPointsFor(path, &stopped)
	require.NoError(t, os.WriteFile(path, []byte("said.after 2\n"), 0o600))
	w := newWorld(t)
	m := newModel(text("one"), text("two"))

	w.say("first")
	w.run(m, settings(), w.saidTimes(1))
	assert.Zero(t, stopped)
	w.say("second")
	w.run(m, settings(), w.saidTimes(2))
	assert.Equal(t, 1, stopped)
}
