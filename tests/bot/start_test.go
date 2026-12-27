//go:build linux

package bot_test

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

// helloWithin is how long the core gives a plugin to say Hello, and a little more.
const helloWithin = 12 * time.Second

// The command line reads the example, and the real launcher and core start its commands and files in
// a real box. It says Hello, or the core would end it.
func TestOneBot_TheCommandsAndFilesOfTheExampleStartInTheirBox(t *testing.T) {
	startsInBoxes(t, map[string]string{"desk": "adam-sandbox"})
}

// The two plugins that reach a network, each through the gateway of its box.
func TestOneBot_TheBrainAndTheToolServerOfTheExampleStartInTheirBoxes(t *testing.T) {
	startsInBoxes(t, map[string]string{"llm": "adam-brain-llm", "web": "adam-tools"})
}

// startsInBoxes starts a body of the example and holds that these plugins, by their names in the spec,
// run and are not ended.
func startsInBoxes(t *testing.T, plugins map[string]string) {
	t.Helper()
	t.Skip("blocked: the core takes its spec only over body.sock, which it does not serve yet; adam#79 brings this back")
	b := newBot(t, nil)
	b.start()

	started := map[string]int{}
	b.wait("each plugin runs", func() bool {
		for name, program := range plugins {
			if found := b.processes(program); len(found) == 1 {
				started[name] = found[0]
			}
		}
		return len(started) == len(plugins)
	})
	// The wait is the thing tested: a plugin that says no Hello is ended only after it.
	time.Sleep(helloWithin)

	for name, program := range plugins {
		assert.Equal(t, []int{started[name]}, b.processes(program), "%s was ended", program)
		assert.NotContains(t, b.log("core"), "`"+name+"` ")
	}
}

// processes returns the running processes of this body's `adam run` and below that are this program.
func (b *bot) processes(program string) []int {
	b.t.Helper()
	entries, err := os.ReadDir("/proc")
	require.NoError(b.t, err)
	parents, named := map[int]int{}, []int{}
	for _, entry := range entries {
		pid, err := strconv.Atoi(entry.Name())
		if err != nil {
			continue
		}
		// A process that ended since the folder was read has neither file.
		stat, err := os.ReadFile(filepath.Join("/proc", entry.Name(), "stat"))
		if err != nil {
			continue
		}
		fields := strings.Fields(string(stat[strings.LastIndexByte(string(stat), ')')+1:]))
		parents[pid], _ = strconv.Atoi(fields[1])
		line, err := os.ReadFile(filepath.Join("/proc", entry.Name(), "cmdline"))
		if first, _, _ := strings.Cut(string(line), "\x00"); err == nil && filepath.Base(first) == program {
			named = append(named, pid)
		}
	}
	var found []int
	for _, pid := range named {
		for at := pid; at > 1; at = parents[at] {
			if at == b.run.Process.Pid {
				found = append(found, pid)
				break
			}
		}
	}
	return found
}
