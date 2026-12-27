//go:build stoppoints && unix

package brain

import (
	"log/slog"
	"os"
	"slices"
	"strconv"
	"strings"
	"syscall"
)

// The launcher of a build for tests puts the file there. It is read again at every point.
var (
	stopFile = "/run/adam/stop/stop-at"
	stopSelf = func() {
		if err := syscall.Kill(os.Getpid(), syscall.SIGSTOP); err != nil {
			slog.Error("stop at a stop point", "error", err)
		}
	}
	stopVisits = map[string]int{}
)

// stopPoint stops the process when the file names this point and this visit of it. r is the record
// about to be written or just written, nil for a snapshot.
func stopPoint(r *record, when string) {
	name := pointOf(r) + "." + when
	stopVisits[name]++
	data, err := os.ReadFile(stopFile)
	if err != nil {
		return
	}
	if slices.Contains(strings.Split(string(data), "\n"), name+" "+strconv.Itoa(stopVisits[name])) {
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
