//go:build stoppoints

// Package stop lets a test of the whole body stop the launcher and the supervisors at the points at which
// a crash could matter.
package stop

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"sync"
	"time"

	"golang.org/x/sys/unix"
)

var (
	mu     sync.Mutex
	folder string
	times  = map[string]int{}
)

// In says in which folder the file stop-at is.
func In(path string) {
	mu.Lock()
	defer mu.Unlock()
	folder = path
}

// Folder is the folder of the body with the file stop-at of a program, empty without one.
func Folder(body, program string) string {
	path := filepath.Join(body, "stop", program)
	if info, err := os.Stat(path); err != nil || !info.IsDir() {
		return ""
	}
	return path
}

// Pass gives the record of a box the file stop-at for its supervisor.
func Pass(body, record string) {
	if b, err := os.ReadFile(filepath.Join(body, "stop", "supervisor", "stop-at")); err == nil {
		_ = os.WriteFile(filepath.Join(record, "stop-at"), b, 0o600)
	}
}

// At is a point of the list in internal/launcher/stop-points. The process stops when it comes there for
// the time that the file stop-at names: `<point> <how many times>`.
func At(point string) {
	mu.Lock()
	times[point]++
	here, in := fmt.Sprintf("%s %d", point, times[point]), folder
	mu.Unlock()
	asked := func() bool {
		var name string
		var time int
		b, err := os.ReadFile(filepath.Join(in, "stop-at"))
		if err != nil {
			return false
		}
		_, err = fmt.Sscan(string(b), &name, &time)
		return err == nil && fmt.Sprintf("%s %d", name, time) == here
	}
	if in == "" || !asked() {
		return
	}
	if os.Getpid() != 1 {
		// To this thread, so that it does not come back from the call before all have stopped.
		runtime.LockOSThread()
		defer runtime.UnlockOSThread()
		_ = unix.Tgkill(os.Getpid(), unix.Gettid(), unix.SIGSTOP)
		return
	}
	// The kernel lets no signal from its own box stop the first process. It says where it is and waits
	// until the file that asked is gone.
	_ = os.WriteFile(filepath.Join(in, "stopped-at"), []byte(here+"\n"), 0o600)
	for asked() {
		time.Sleep(5 * time.Millisecond)
	}
}
