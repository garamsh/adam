package stop_test

import (
	"io/fs"
	"os"
	"os/exec"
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
	for _, root := range []string{"..", "../../../cmd/adam-launcher"} {
		require.NoError(t, filepath.WalkDir(root, func(path string, _ fs.DirEntry, err error) error {
			if err != nil || !strings.HasSuffix(path, ".go") || strings.HasSuffix(path, "_test.go") {
				return err
			}
			source, err := os.ReadFile(path)
			for _, found := range call.FindAllStringSubmatch(string(source), -1) {
				called = append(called, strings.Trim(found[1], `"`))
			}
			return err
		}))
	}
	slices.Sort(called)
	assert.Equal(t, called, listed, "each point once and in order")
}

func TestOnlyABuildWithTheTagStops(t *testing.T) {
	t.Parallel()
	for tags, want := range map[string]bool{"": false, "stoppoints": true} {
		binary := filepath.Join(t.TempDir(), "adam-launcher")
		out, err := exec.Command("go", "build", "-tags", tags, "-o", binary, "github.com/garamsh/adam/cmd/adam-launcher").CombinedOutput()
		require.NoError(t, err, "%s", out)
		b, err := os.ReadFile(binary)
		require.NoError(t, err)
		for _, trace := range []string{"stop-at", "stopped-at", "supervisor-start-mark.before"} {
			assert.Equal(t, want, strings.Contains(string(b), trace), "%q: %s", tags, trace)
		}
	}
}
