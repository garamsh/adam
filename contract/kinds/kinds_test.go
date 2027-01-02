package kinds_test

import (
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/contract/kinds"
)

// The command line puts into a spec the packages that the Rust crate includes (`src/lib.rs`).
func TestPackage_GivesWhatTheCommandLinePutsIntoASpec(t *testing.T) {
	source, err := os.ReadFile("src/lib.rs")
	require.NoError(t, err)
	var included []string
	for _, found := range regexp.MustCompile(`include_bytes!\("\.\./(packages/[^"]+)"\)`).FindAllStringSubmatch(string(source), -1) {
		included = append(included, found[1])
	}
	files, err := filepath.Glob("packages/*.binpb")
	require.NoError(t, err)
	require.NotEmpty(t, files)
	require.ElementsMatch(t, files, included)

	for _, path := range included {
		name := strings.TrimSuffix(filepath.Base(path), ".binpb")
		want, err := os.ReadFile(path)
		require.NoError(t, err)

		got, ok := kinds.Package(name)

		assert.True(t, ok, name)
		assert.Equal(t, want, got, name)
	}
}

func TestPackage_NameWithoutAPackage(t *testing.T) {
	for _, name := range []string{"", "files", "files.v9", "../kinds.go"} {
		_, ok := kinds.Package(name)

		assert.False(t, ok, name)
	}
}
