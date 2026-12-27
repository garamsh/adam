package stop_test

import (
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestTheListIsWhatTheCodeHas(t *testing.T) {
	t.Parallel()
	b, err := os.ReadFile("../stop-points")
	require.NoError(t, err)
	listed := strings.Fields(string(b))
	call := regexp.MustCompile(`stop\.At\(([^)]*)\)`)
	var called []string
	require.NoError(t, filepath.WalkDir("..", func(path string, _ fs.DirEntry, err error) error {
		if err != nil || !strings.HasSuffix(path, ".go") || strings.HasSuffix(path, "_test.go") {
			return err
		}
		source, err := os.ReadFile(path)
		for _, found := range call.FindAllStringSubmatch(string(source), -1) {
			called = append(called, strings.Trim(found[1], `"`))
		}
		return err
	}))
	slices.Sort(called)
	assert.Equal(t, called, listed, "each point once and in order")
}
