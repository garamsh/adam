package box_test

import (
	"encoding/json"
	"log/slog"
	"os"
	"testing"
	"time"

	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/box"
)

// comparedBox is a box that the tests of run/box describe, to hold what this package makes of it
// against what they make of it.
type comparedBox struct {
	Record     string `json:"record"`
	Bubblewrap string `json:"bubblewrap"`
	SystemdRun string `json:"systemd_run"`
	Mounts     []struct {
		Target   string `json:"target"`
		Open     string `json:"open"`
		Writable bool   `json:"writable"`
		Data     string `json:"data"`
		Link     string `json:"link"`
	} `json:"mounts"`
	Command     []string `json:"command"`
	Environment []string `json:"environment"`
	Directory   string   `json:"directory"`
	Inherit     []string `json:"inherit"`
	Output      string   `json:"output"`
	MaxOutput   uint64   `json:"max_output"`
	Gateway     string   `json:"gateway"`
	Held        []string `json:"held"`
	MaxMemory   uint64   `json:"max_memory"`
	CPUWeight   uint32   `json:"cpu_weight"`
	// Path is the PATH of the other launcher, which go test changes for this one.
	Path string `json:"path"`
}

// TestStartForRust starts the box of the file that ADAM_BOX_COMPARE names, and waits for its end.
func TestStartForRust(t *testing.T) {
	path := os.Getenv("ADAM_BOX_COMPARE")
	if path == "" {
		t.Skip("the tests of run/box ask for it")
	}
	content, err := os.ReadFile(path)
	require.NoError(t, err)
	var c comparedBox
	require.NoError(t, json.Unmarshal(content, &c))
	t.Setenv("PATH", c.Path)

	opened := func(path string, flags int) *os.File {
		f, err := os.OpenFile(path, flags, 0o600)
		require.NoError(t, err)
		t.Cleanup(func() { _ = f.Close() })
		return f
	}
	spec := box.Spec{
		Command: c.Command, Environment: c.Environment, Directory: c.Directory, MaxOutput: c.MaxOutput,
		Gateway: c.Gateway, MaxMemory: c.MaxMemory, CPUWeight: c.CPUWeight,
	}
	for _, m := range c.Mounts {
		mount := box.Mount{Target: m.Target, Writable: m.Writable, Link: m.Link}
		switch {
		case m.Open != "":
			mount.File = opened(m.Open, unix.O_PATH)
		case m.Link == "":
			mount.Data = []byte(m.Data)
		}
		spec.Mounts = append(spec.Mounts, mount)
	}
	for _, file := range c.Inherit {
		spec.Inherit = append(spec.Inherit, opened(file, os.O_RDWR|os.O_APPEND))
	}
	if c.Output != "" {
		spec.Output = opened(c.Output, os.O_WRONLY)
	}
	for _, file := range c.Held {
		spec.Held = append(spec.Held, opened(file, os.O_RDWR))
	}
	m, err := box.NewMaker(box.Tools{Bubblewrap: c.Bubblewrap, SystemdRun: c.SystemdRun}, slog.Default())
	require.NoError(t, err)
	t.Cleanup(func() { _ = m.Close() })
	r, err := box.Make(c.Record)
	require.NoError(t, err)
	ended := make(chan struct{})
	require.NoError(t, m.Start(r, spec, func() {}, func() { close(ended) }))
	select {
	case <-ended:
	case <-time.After(patience):
		require.FailNow(t, "the box did not end", "%s", r.Notes())
	}
}
