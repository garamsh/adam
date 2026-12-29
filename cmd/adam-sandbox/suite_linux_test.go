package main

import (
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/pkg/sdk/conformance"
)

// The suites `command` and `files` of adam-conformance, against the built program. Their fake launcher closes
// no box; what a box holds in is tested at the launcher.
func TestThePluginPassesTheSuitesOfItsDevices(t *testing.T) {
	t.Parallel()
	program := filepath.Join(t.TempDir(), "adam-sandbox")
	output, err := exec.CommandContext(t.Context(), "go", "build", "-o", program, ".").CombinedOutput()
	require.NoError(t, err, "%s", output)

	for _, suite := range []string{"command", "files"} {
		t.Run(suite, func(t *testing.T) {
			t.Parallel()
			conformance.Run(t, suite, conformance.Subject{Program: program, CommandBox: true})
		})
	}
}
