//go:build linux

package bot_test

import (
	"io/fs"
	"math/rand/v2"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestOneBot_ZZManyStops(t *testing.T) {
	b := scenario(t, nil)
	late := 0
	for round := 0; round < 1000 && late < 4; round++ {
		if round > 0 {
			b.start()
			b.ready()
		}
		wait := time.Duration(rand.IntN(200)) * time.Millisecond
		time.Sleep(wait)
		began := time.Now()
		b.stop()
		if took := time.Since(began); took > time.Second {
			late++
			t.Logf("LATESTOP round %d wait %s took %s", round, wait, took)
		}
		if round%50 == 0 {
			t.Logf("ROUND %d", round)
		}
	}
}

func (b *bot) diagnose(began time.Time, over chan struct{}) {
	select {
	case <-over:
		return
	case <-time.After(3 * time.Second):
	}
	out, _ := exec.Command("ps", "-eo", "pid,ppid,etimes,stat,wchan:30,args", "--forest").CombinedOutput()
	var kept []string
	for _, line := range strings.Split(string(out), "\n") {
		if strings.Contains(line, "adam") || strings.Contains(line, "bwrap") || strings.Contains(line, "sluice") || strings.Contains(line, "sleep 5") {
			if len(line) > 260 {
				line = line[:260]
			}
			kept = append(kept, line)
		}
	}
	b.t.Logf("AFTER 3 s OF STOP (%s):\n%s", b.folder(), strings.Join(kept, "\n"))
	for _, program := range []string{"adam-brain-llm", "adam-sandbox", "adam-tools"} {
		for _, pid := range b.processes(program) {
			status, _ := os.ReadFile(filepath.Join("/proc", itoa(pid), "status"))
			b.t.Logf("LATE %s %d\n%s", program, pid, status)
			_ = syscall.Kill(pid, syscall.SIGQUIT)
		}
	}
	for _, program := range []string{"adam-launcher"} {
		for _, pid := range b.processes(program) {
			b.t.Logf("QUIT %s %d", program, pid)
			time.Sleep(200 * time.Millisecond)
		}
	}
	time.Sleep(300 * time.Millisecond)
	_ = filepath.WalkDir(b.folder(), func(path string, d fs.DirEntry, err error) error {
		if err == nil && d.Type().IsRegular() && (strings.HasSuffix(path, ".log") || strings.Contains(path, "/logs/") || strings.HasSuffix(path, "sluice/log")) {
			content, _ := os.ReadFile(path)
			if len(content) > 30000 {
				content = content[len(content)-30000:]
			}
			b.t.Logf("LOG %s\n%s", path, content)
		}
		return nil
	})
}

func itoa(n int) string { return strconv.Itoa(n) }
