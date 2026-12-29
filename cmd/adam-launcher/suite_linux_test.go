package main

import (
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/pkg/sdk/conformance"
)

// The suite `launcher` of adam-conformance, against the built program with real boxes.
func TestTheLauncherPassesItsSuite(t *testing.T) {
	t.Parallel()
	program := filepath.Join(t.TempDir(), "adam-launcher")
	output, err := exec.CommandContext(t.Context(), "go", "build", "-o", program, ".").CombinedOutput()
	require.NoError(t, err, "%s", output)

	conformance.Run(t, "launcher", conformance.Subject{Program: program})
}
