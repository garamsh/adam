//go:build stoppoints && linux

package brain

import (
	"log/slog"
	"os"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"

	"golang.org/x/sys/unix"
)

// The launcher of a build for tests puts the file there. It is read again at every point.
var (
	stopFile = "/run/adam/stop/stop-at"
	stopSelf = func() {
		// To this thread, so that it does not come back from the call before all have stopped.
		runtime.LockOSThread()
		defer runtime.UnlockOSThread()
		if err := unix.Tgkill(os.Getpid(), unix.Gettid(), unix.SIGSTOP); err != nil {
			slog.Error("stop at a stop point", "error", err)
		}
	}
	stopVisits = map[string]int{}
	stopMu     sync.Mutex
)

// stopPoint stops the process when the file names this point and this visit of it. r is the record
// about to be written or just written, nil for a snapshot.
func stopPoint(r *record, when string) {
	name := pointOf(r) + "." + when
	// A test has many brains in one process.
	stopMu.Lock()
	stopVisits[name]++
	here := name + " " + strconv.Itoa(stopVisits[name])
	stopMu.Unlock()
	data, err := os.ReadFile(stopFile)
	if err != nil {
		return
	}
	if slices.Contains(strings.Split(string(data), "\n"), here) {
		stopSelf()
	}
}

// pointOf names a write after what it does. Each name is a line of the file stop-points.
func pointOf(r *record) string {
	switch {
	case r == nil:
		return "snapshot"
	case r.Write != nil:
		return "intent"
	case r.Waits != nil:
		return "waiting"
	case r.Spent != nil:
		return "spent"
	case r.Reply != nil:
		return "answer"
	case r.Stop != nil:
		return "stop"
	case r.Summary != nil:
		return "summary"
	case r.Begin != nil:
		return "begin"
	case r.Start:
		return "start"
	case r.Running != nil:
		return "running"
	case r.Results != nil:
		return "result"
	case r.TextEnds != nil:
		return "said"
	case r.Text != nil:
		return "text"
	case r.Ended != nil:
		return "ended"
	default:
		return "note"
	}
}
