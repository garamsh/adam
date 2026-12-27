package box

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"time"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/stop"
)

// The names in a Record. What is written after the box is made has its room on the disk from the
// start, so that a stop and an end can be written when the disk is full.
const (
	startMark      = "start"           // made once, by a link from one of the two below
	supervisorMark = "mark-supervisor" // what the supervisor writes before it links it
	launcherMark   = "mark-launcher"   // what the launcher writes before it links it
	endRoom        = "end-room"        // renamed to endFile when it is written
	endFile        = "end"
	whyFile        = "why"
	aliveFile      = "alive"   // locked by the supervisor for as long as it lives
	lifePipe       = "life"    // held open by the box; its end says that nothing of the box is left
	controlPipe    = "control" // signals, from the launcher to the supervisor
	notesFile      = "notes"   // what the box's own programs print about a box they cannot make
)

// roomSize is the size of each file that is made in advance.
const roomSize = 4096

// maxWhy is the most bytes of the reason of a signal.
const maxWhy = 100

// Record is the folder of one box on the launcher's disk. No box holds it.
type Record struct {
	path string
}

// mark is the content of the start mark.
type mark struct {
	// Launcher says who made it. The program starts only behind a mark of the supervisor.
	Launcher bool `json:"launcher"`
	// Refused says that the supervisor made it to say why it starts nothing.
	Refused bool   `json:"refused"`
	Cause   Cause  `json:"cause"`
	Reason  string `json:"reason"`
}

// ending is the content of the end.
type ending struct {
	// NotStarted says that the program could not be started although the mark was made.
	NotStarted bool   `json:"not_started"`
	Cause      Cause  `json:"cause"`
	Reason     string `json:"reason"`
	End        End    `json:"end"`
	Dropped    uint64 `json:"dropped"`
	Why        string `json:"why"`
}

// signalOrder is one line of the control pipe.
type signalOrder struct {
	Signal      int32  `json:"signal"`
	KillAfterMS uint32 `json:"kill_after_ms"`
	Why         string `json:"why"`
}

// At returns the Record in a folder. It need not exist.
func At(path string) Record { return Record{path: path} }

// Path is the folder.
func (r Record) Path() string { return r.path }

// Make makes the Record and brings it to the disk. It returns ErrExists when the name was used.
func Make(path string) (Record, error) {
	r := Record{path: path}
	if err := os.Mkdir(path, 0o700); err != nil {
		if errors.Is(err, fs.ErrExist) {
			return r, ErrExists
		}
		return r, fmt.Errorf("take the name of a box: %w", err)
	}
	if err := r.fill(); err != nil {
		// A name without its room is no use, and nothing was started under it.
		return r, errors.Join(fmt.Errorf("make the folder of a box: %w", err), os.RemoveAll(path))
	}
	return r, nil
}

func (r Record) fill() error {
	for _, name := range []string{supervisorMark, launcherMark, endRoom, whyFile} {
		f, err := os.OpenFile(filepath.Join(r.path, name), os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
		if err != nil {
			return err
		}
		if err := errors.Join(writeRoom(f, nil), f.Close()); err != nil {
			return err
		}
	}
	for _, name := range []string{lifePipe, controlPipe} {
		if err := unix.Mkfifo(filepath.Join(r.path, name), 0o600); err != nil {
			return err
		}
	}
	return errors.Join(syncFolder(r.path), syncFolder(filepath.Dir(r.path)))
}

// whole reports whether all of the Record was made.
func (r Record) whole() bool {
	_, err := os.Stat(filepath.Join(r.path, controlPipe))
	return err == nil
}

// Repair makes whole a Record whose making a crash cut short. Nothing can have been started from it.
func (r Record) Repair() error {
	if r.whole() {
		return nil
	}
	entries, err := os.ReadDir(r.path)
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if err := os.Remove(filepath.Join(r.path, entry.Name())); err != nil {
			return err
		}
	}
	return r.fill()
}

// errBroken is returned for a file of a Record that is not what was written.
var errBroken = errors.New("it was changed or the disk has lost it")

// State reads what is known of the box and changes nothing. Of a Record that is broken nobody can tell
// what became of the program, which may have run.
func (r Record) State() (State, error) {
	state, err := r.state()
	if errors.Is(err, errBroken) {
		return State{Phase: Ended, End: End{How: Lost}}, nil
	}
	return state, err
}

func (r Record) state() (State, error) {
	if s, ok, err := r.ended(); ok || err != nil {
		return s, err
	}
	var m mark
	found, err := r.read(startMark, &m)
	if err != nil {
		return State{}, err
	}
	why, err := r.why()
	if err != nil {
		return State{}, err
	}
	if !found {
		return State{Phase: Waiting, Why: why}, nil
	}
	if m.Launcher || m.Refused {
		return State{Phase: NotStarted, Cause: m.Cause, Reason: m.Reason, Why: why}, nil
	}
	alive, err := r.supervisor()
	if err != nil {
		return State{}, err
	}
	if alive != 0 {
		return State{Phase: Running, Why: why}, nil
	}
	// The supervisor may have ended after the first look at its last word.
	if s, ok, err := r.ended(); ok || err != nil {
		return s, err
	}
	return State{Phase: Ended, End: End{How: Lost}, Why: why}, nil
}

func (r Record) ended() (State, bool, error) {
	var e ending
	found, err := r.read(endFile, &e)
	if !found || err != nil {
		return State{}, false, err
	}
	if e.NotStarted {
		return State{Phase: NotStarted, Cause: e.Cause, Reason: e.Reason, Why: e.Why}, true, nil
	}
	return State{Phase: Ended, End: e.End, Dropped: e.Dropped, Why: e.Why}, true, nil
}

func (r Record) why() (string, error) {
	var why string
	_, err := r.read(whyFile, &why)
	return why, err
}

// Settle makes the start mark if it is free, so that the program can never start, and returns the
// state after that. Calls for one Record do not run at the same time.
func (r Record) Settle(cause Cause, reason string) (State, error) {
	state, err := r.State()
	if err != nil || state.Phase != Waiting {
		return state, err
	}
	dir, err := os.Open(r.path)
	if err != nil {
		return State{}, err
	}
	defer dir.Close()
	stop.At("settle.before")
	if _, err := makeMark(dir, launcherMark, mark{Launcher: true, Cause: cause, Reason: reason}); err != nil {
		return State{}, err
	}
	stop.At("settle.after")
	return r.State()
}

// Signal sends a signal to all processes in the box, and SIGKILL to what is left after killAfter when
// that is not 0. The supervisor keeps that time, so it outlives the launcher. A `why` is on the disk
// before the signal. The program gets a signal that comes between the mark and its start as soon as it
// is there.
func (r Record) Signal(signal unix.Signal, killAfter time.Duration, why string) error {
	if len(why) > maxWhy {
		return fmt.Errorf("the reason of a signal has %d bytes, and at most %d are kept", len(why), maxWhy)
	}
	if why != "" {
		stop.At("why.before")
		f, err := os.OpenFile(filepath.Join(r.path, whyFile), os.O_WRONLY, 0)
		if err != nil {
			return err
		}
		content, err := json.Marshal(why)
		if err != nil {
			return errors.Join(err, f.Close())
		}
		if err := errors.Join(writeRoom(f, content), f.Close()); err != nil {
			return fmt.Errorf("write why a box is signalled: %w", err)
		}
		stop.At("why.after")
	}
	line, err := json.Marshal(signalOrder{Signal: int32(signal), KillAfterMS: uint32(killAfter.Milliseconds()), Why: why})
	if err != nil {
		return err
	}
	// Without a reader the box has ended, and there is nothing to signal.
	pipe, err := os.OpenFile(filepath.Join(r.path, controlPipe), os.O_WRONLY|unix.O_NONBLOCK, 0)
	if errors.Is(err, unix.ENXIO) {
		return nil
	}
	if err != nil {
		return err
	}
	_, err = pipe.Write(append(line, '\n'))
	if errors.Is(err, unix.EPIPE) {
		err = nil
	}
	return errors.Join(err, pipe.Close())
}

// Follow calls changed after each change of the box and returns when nothing of the box is left.
func (r Record) Follow(changed func()) error {
	pipe, err := os.OpenFile(filepath.Join(r.path, lifePipe), os.O_RDONLY|unix.O_NONBLOCK, 0)
	if err != nil {
		return err
	}
	return r.follow(pipe, changed)
}

func (r Record) follow(pipe *os.File, changed func()) error {
	defer pipe.Close()
	memory := r.watchMemory()
	defer func() { memory.close() }()
	b := make([]byte, 16)
	for {
		n, err := pipe.Read(b)
		if memory == nil && n > 0 {
			memory = r.watchMemory()
		}
		if n > 0 {
			changed()
		}
		if errors.Is(err, io.EOF) {
			if memory.close() {
				return r.endForMemory()
			}
			return nil
		}
		if err != nil {
			return err
		}
	}
}

// endForMemory writes the end of a box in which the kernel ended a process for want of memory, when the
// supervisor could not since it was ended too. All that was left in the box got this signal then.
func (r Record) endForMemory() error {
	state, err := r.State()
	if err != nil || state.Phase != Ended || state.End.How != Lost {
		return err
	}
	dir, err := os.Open(r.path)
	if err != nil {
		return err
	}
	return errors.Join(writeEnd(dir, ending{End: End{How: Signalled, Code: int32(unix.SIGKILL)}, Why: state.Why}), dir.Close())
}

// Notes is the end of what the programs that make a box printed.
func (r Record) Notes() string {
	b, err := os.ReadFile(filepath.Join(r.path, notesFile))
	if err != nil {
		return ""
	}
	if len(b) > 500 {
		b = b[len(b)-500:]
	}
	return strings.TrimSpace(strings.ToValidUTF8(string(b), "?"))
}

func (r Record) read(name string, into any) (bool, error) {
	b, err := os.ReadFile(filepath.Join(r.path, name))
	if errors.Is(err, fs.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if b = bytes.TrimSpace(b); len(b) == 0 {
		return false, nil
	}
	if err := json.Unmarshal(b, into); err != nil {
		return false, fmt.Errorf("read %s of a box: %w: %w", name, errBroken, err)
	}
	return true, nil
}

// makeMark makes the start mark from the file of its maker. It reports whether this call made it.
func makeMark(dir *os.File, from string, m mark) (bool, error) {
	m.Reason = shortened(m.Reason)
	content, err := json.Marshal(m)
	if err != nil {
		return false, err
	}
	fd := int(dir.Fd())
	if err := fillAt(fd, from, content); err != nil {
		return false, fmt.Errorf("write the start mark: %w", err)
	}
	if err := unix.Linkat(fd, from, fd, startMark, 0); err != nil {
		if errors.Is(err, unix.EEXIST) {
			return false, nil
		}
		return false, fmt.Errorf("make the start mark: %w", err)
	}
	return true, dir.Sync()
}

// writeEnd writes the end, whole or not at all.
func writeEnd(dir *os.File, e ending) error {
	e.Reason = shortened(e.Reason)
	content, err := json.Marshal(e)
	if err != nil {
		return err
	}
	fd := int(dir.Fd())
	if err := fillAt(fd, endRoom, content); err != nil {
		return fmt.Errorf("write the end: %w", err)
	}
	if err := unix.Renameat(fd, endRoom, fd, endFile); err != nil {
		return fmt.Errorf("write the end: %w", err)
	}
	return dir.Sync()
}

func fillAt(dir int, name string, content []byte) error {
	fd, err := unix.Openat(dir, name, unix.O_WRONLY|unix.O_CLOEXEC|unix.O_NOFOLLOW, 0)
	if err != nil {
		return err
	}
	f := os.NewFile(uintptr(fd), name)
	return errors.Join(writeRoom(f, content), f.Close())
}

// writeRoom writes content and fills the room behind it with spaces.
func writeRoom(f *os.File, content []byte) error {
	if len(content) > roomSize {
		return fmt.Errorf("%d bytes do not fit in %d", len(content), roomSize)
	}
	b := append(bytes.Clone(content), bytes.Repeat([]byte{' '}, roomSize-len(content))...)
	if _, err := f.WriteAt(b, 0); err != nil {
		return err
	}
	return f.Sync()
}

// shortened keeps a sentence within the room of a file, also when each byte of it is escaped.
func shortened(s string) string {
	const most = 500
	if len(s) > most {
		s = s[:most]
	}
	return strings.ToValidUTF8(s, "?")
}

func syncFolder(path string) error {
	dir, err := os.Open(path)
	if err != nil {
		return err
	}
	return errors.Join(dir.Sync(), dir.Close())
}

// supervisor returns the process that holds the lock of the box's supervisor, 0 when none does.
func (r Record) supervisor() (int, error) {
	f, err := os.OpenFile(filepath.Join(r.path, aliveFile), os.O_RDWR, 0)
	if errors.Is(err, fs.ErrNotExist) {
		return 0, nil
	}
	if err != nil {
		return 0, err
	}
	defer f.Close()
	lock := unix.Flock_t{Type: unix.F_WRLCK, Whence: io.SeekStart}
	if err := unix.FcntlFlock(f.Fd(), unix.F_GETLK, &lock); err != nil {
		return 0, fmt.Errorf("look for a box's supervisor: %w", err)
	}
	if lock.Type == unix.F_UNLCK {
		return 0, nil
	}
	return int(lock.Pid), nil
}

// holdAlive takes the lock that says that the supervisor lives. It is let go when the process ends.
func holdAlive(dir *os.File) (*os.File, error) {
	fd, err := unix.Openat(int(dir.Fd()), aliveFile, unix.O_RDWR|unix.O_CREAT|unix.O_CLOEXEC|unix.O_NOFOLLOW, 0o600)
	if err != nil {
		return nil, err
	}
	f := os.NewFile(uintptr(fd), aliveFile)
	lock := unix.Flock_t{Type: unix.F_WRLCK, Whence: io.SeekStart}
	if err := unix.FcntlFlock(f.Fd(), unix.F_SETLK, &lock); err != nil {
		return nil, errors.Join(fmt.Errorf("lock %s: %w", aliveFile, err), f.Close())
	}
	return f, nil
}
