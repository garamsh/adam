package launcher

import (
	"crypto/sha256"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"sync"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestStore_ACopyStartsWhileOtherProcessesAre(t *testing.T) {
	t.Parallel()
	const path = "/usr/bin/true"
	content, err := os.ReadFile(path)
	require.NoError(t, err)
	digest := sha256.Sum256(content)
	folder, done := t.TempDir(), make(chan struct{})
	var others sync.WaitGroup
	for range 4 {
		others.Go(func() {
			for {
				select {
				case <-done:
					return
				default:
					assert.NoError(t, exec.Command(path).Run())
				}
			}
		})
	}
	defer others.Wait()
	defer close(done)
	for n := range 300 {
		stored := filepath.Join(folder, strconv.Itoa(n))
		require.NoError(t, store(path, stored, digest[:]))
		require.NoError(t, exec.Command(stored).Run(), "copy %d", n)
	}
}
