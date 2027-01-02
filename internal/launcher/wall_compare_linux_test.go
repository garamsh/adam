package launcher

import (
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"syscall"
	"testing"

	"github.com/stretchr/testify/require"

	corev1beta1 "github.com/garamsh/adam/sdk/go/contract/adam/core/v1beta1"
)

// TestWallsForRust says what this wall decides about the cases that the Rust one describes in a file,
// so that its test can hold both against each other. It does nothing on its own.
func TestWallsForRust(t *testing.T) {
	at := os.Getenv("ADAM_WALL_COMPARE")
	if at == "" {
		t.Skip("the Rust test runs it")
	}
	type opening struct {
		Path string `json:"path"`
		Flag bool   `json:"flag"`
	}
	var cases struct {
		Body     string     `json:"body"`
		Program  string     `json:"program"`
		Targets  [][]string `json:"targets"`
		Opens    []opening  `json:"opens"`
		Folders  []opening  `json:"folders"`
		Programs []program  `json:"programs"`
	}
	text, err := os.ReadFile(at)
	require.NoError(t, err)
	require.NoError(t, json.Unmarshal(text, &cases))
	w, err := newWall(cases.Body)
	require.NoError(t, err)

	// What the kernel answers is worded differently, so only that it did not open is compared.
	verdict := func(f *os.File, err error) string {
		var path *fs.PathError
		var number syscall.Errno
		switch {
		case err == nil:
			if f != nil {
				require.NoError(t, f.Close())
			}
			return "ok"
		case errors.As(err, &path) || errors.As(err, &number):
			return "cannot"
		}
		return err.Error()
	}
	var out struct {
		Targets []string          `json:"targets"`
		Opens   []string          `json:"opens"`
		Folders []string          `json:"folders"`
		Machine map[string]string `json:"machine"`
	}
	for _, targets := range cases.Targets {
		var folders []*corev1beta1.Folder
		for _, target := range targets {
			folders = append(folders, &corev1beta1.Folder{Target: target})
		}
		out.Targets = append(out.Targets, verdict(nil, w.checkTargets(folders, cases.Program)))
	}
	for _, o := range cases.Opens {
		out.Opens = append(out.Opens, verdict(w.open(o.Path, o.Flag)))
	}
	for _, o := range cases.Folders {
		out.Folders = append(out.Folders, verdict(w.openFolder(o.Path, o.Flag, cases.Programs)))
	}
	var m mounts
	m.addMachine()
	out.Machine = map[string]string{}
	for _, mount := range m.list {
		out.Machine[mount.Target] = string(mount.Data)
	}
	text, err = json.Marshal(out)
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(at+".out", text, 0o600))
}
