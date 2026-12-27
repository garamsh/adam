package box

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestOutput_FinishTakesWhatIsLeftAlthoughAnotherMayStillWrite(t *testing.T) {
	from, to, err := os.Pipe()
	require.NoError(t, err)
	defer to.Close()
	file, err := os.Create(filepath.Join(t.TempDir(), "output"))
	require.NoError(t, err)
	defer file.Close()
	k := &output{from: from, to: file, room: 3, done: make(chan struct{})}
	// Its reader has stopped with this in the pipe.
	close(k.done)
	_, err = to.WriteString("left")
	require.NoError(t, err)
	k.finish()
	content, err := os.ReadFile(file.Name())
	require.NoError(t, err)
	assert.Equal(t, "lef", string(content))
	assert.Equal(t, uint64(1), k.dropped)
}
