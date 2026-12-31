//go:build unix

package main

import (
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/pkg/sdk/conformance"
)

func TestDice_EachToolPassesTheToolsSuite(t *testing.T) {
	program := filepath.Join(t.TempDir(), "dice")
	output, err := exec.CommandContext(t.Context(), "go", "build", "-o", program, ".").CombinedOutput()
	require.NoError(t, err, "%s", output)
	for _, call := range []string{`roll {"sides":6}`, `rolls {}`} {
		t.Run(call, func(t *testing.T) {
			conformance.Run(t, "tools", conformance.Subject{
				Program: program, Settings: map[string]string{"file": "{folder}/rolls"}, Call: call,
			})
		})
	}
}
