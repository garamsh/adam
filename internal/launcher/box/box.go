// Package box runs one program in a box of its own and keeps on the disk what becomes of it, so that
// a launcher that was started anew can tell.
//
// A box has a folder, its Record. The supervisor is the first process in the box: it makes the start
// mark in the Record, starts the program only when it made it, and writes the end there.
package box

import (
	"errors"
	"os"
	"time"
)

// Verb is the first argument of the program that is a box's supervisor.
const Verb = "supervise"

// ProxyAddress is where programs of a box with a gateway find it, on the box's own loopback.
const ProxyAddress = "127.0.0.1:3128"

// Errors a caller tells apart.
var (
	// ErrExists is returned for the name of a box that was used before.
	ErrExists = errors.New("the name was used before")
	// ErrNoLimits is returned for a box with a memory limit on a machine that cannot hold it.
	ErrNoLimits = errors.New("this machine gives the launcher no control group, so it cannot limit memory")
)

// Phase is how far a box is.
type Phase int

// The phases.
const (
	// Waiting: nobody has made the start mark, so the program may still start.
	Waiting Phase = iota
	// Running: the supervisor made the mark and lives.
	Running
	// Ended: the program started and does not run any more.
	Ended
	// NotStarted: the program did not start and never will.
	NotStarted
)

// Cause is why a program did not start.
type Cause int

// The causes.
const (
	// CauseOther is none of the others; the reason says it.
	CauseOther Cause = iota
	// CauseAsked: someone asked before the supervisor had made the mark.
	CauseAsked
	// CauseCancelled: a stop came before the mark.
	CauseCancelled
	// CauseExpired: it was too late to start.
	CauseExpired
	// CauseFolder: the folder it starts in cannot be entered.
	CauseFolder
	// CauseNoRoom: no process, memory or disk for it.
	CauseNoRoom
)

// How is how a program ended.
type How int

// The ways to end.
const (
	// Lost: nobody saw the end.
	Lost How = iota
	// Exited: Code is the exit status.
	Exited
	// Signalled: Code is the signal.
	Signalled
)

// End is the end of a program.
type End struct {
	How  How   `json:"how"`
	Code int32 `json:"code"`
}

// State is what is known of a box.
type State struct {
	Phase Phase
	// End is set when Phase is Ended.
	End End
	// Cause and Reason are set when Phase is NotStarted.
	Cause  Cause
	Reason string
	// Dropped is how many bytes of output were not kept. Known when the program has ended.
	Dropped uint64
	// Why is the reason given with the last signal that came before the end.
	Why string
}

// Mount is one thing a box holds.
type Mount struct {
	// Target is where the box sees it.
	Target string
	// File is an open file or folder that is put there. The box gets this one, whatever its name leads
	// to by now.
	File *os.File
	// Writable lets the box change File.
	Writable bool
	// Data is the content of a small read-only file, when File is nil.
	Data []byte
	// Link makes Target a symbolic link to it, when File and Data are nil.
	Link string
}

// Spec is what a box holds and runs. The caller keeps its files and may close them after Start.
type Spec struct {
	// Mounts are put in in this order, over the empty root of the box.
	Mounts []Mount
	// Command is the program and its arguments. A name without a slash is looked up in the PATH of
	// Environment.
	Command []string
	// Environment is all of the program's.
	Environment []string
	// Directory is where it starts, as the box sees it.
	Directory string
	// StartWithin ends the time in which it may start. 0: no limit.
	StartWithin time.Duration
	// Inherit are the program's descriptors, from 0 on.
	Inherit []*os.File
	// Output, when set, gets standard output and standard error, which then are not in Inherit.
	Output *os.File
	// MaxOutput is how many bytes go to Output.
	MaxOutput uint64
	// Gateway is a Unix socket in the box to which connections to ProxyAddress go. Empty: none.
	Gateway string
	// Held are kept open by the supervisor for as long as the box lives, and reach no program.
	Held []*os.File
	// MaxMemory in bytes. 0: no limit.
	MaxMemory uint64
	// CPUWeight against other boxes. 0: 100.
	CPUWeight uint32
}
