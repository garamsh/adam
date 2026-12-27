//go:build unix

package files

import (
	"crypto/sha256"
	"os"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

// during runs a function when the first bytes of a read have come, and counts the readings.
type during struct {
	change func()
	read   []byte
}

func (d *during) Write(b []byte) (int, error) {
	if d.change != nil {
		d.change()
		d.change = nil
	}
	d.read = append(d.read, b...)
	return len(b), nil
}

func TestReadFile_ReadsAgainWhatChangesWhileItIsRead(t *testing.T) {
	folder := t.TempDir()
	require.NoError(t, os.WriteFile(folder+"/f", []byte("old"), 0o600))
	dir, err := os.Open(folder)
	require.NoError(t, err)
	defer dir.Close()

	still := &during{}
	_, content, err := readFile(dir, "f", 0, 64, still)
	require.NoError(t, err)
	assert.Equal(t, "old", string(content))
	assert.Equal(t, "old", string(still.read), "a file at rest is read once")

	changed := &during{change: func() { assert.NoError(t, os.WriteFile(folder+"/f", []byte("newer"), 0o600)) }}
	s, content, err := readFile(dir, "f", 0, 64, changed)
	require.NoError(t, err)
	assert.Equal(t, "oldernewer", string(changed.read), "the reading that the change came into, then another")
	assert.Equal(t, "newer", string(content))
	digest := sha256.Sum256([]byte("newer"))
	assert.Equal(t, digest[:], s.digest)
}
