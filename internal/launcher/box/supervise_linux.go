package box

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"net"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"reflect"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"
	"unsafe"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/stop"
)

// The descriptors of a supervisor beside 0, 1 and 2. After them come order.Inherit files for the
// program, the output if order.Output, and order.Held files.
const (
	orderFD = 3 + iota
	recordFD
	lifeFD
	controlFD
	firstFreeFD
)

// order is what the launcher tells a supervisor.
type order struct {
	Command     []string `json:"command"`
	Environment []string `json:"environment"`
	Directory   string   `json:"directory"`
	// StartBy is a time of the clock that counts on while the machine sleeps. 0: no limit.
	StartBy   int64  `json:"start_by"`
	Inherit   int    `json:"inherit"`
	Output    bool   `json:"output"`
	MaxOutput uint64 `json:"max_output"`
	Gateway   string `json:"gateway"`
	Held      int    `json:"held"`
	// Limited says that the box has a limit on its memory.
	Limited bool `json:"limited"`
}

// Supervise is the program of a box's first process. It returns the exit status.
func Supervise() int {
	if err := supervise(); err != nil {
		fmt.Fprintln(os.Stderr, "the supervisor of a box:", err)
		return 1
	}
	return 0
}

func supervise() error {
	// Before Alone, after which this process cannot open it any more.
	score, err := os.OpenFile("/proc/self/oom_score_adj", os.O_RDWR, 0)
	if err != nil {
		return err
	}
	if err := Alone(); err != nil {
		return err
	}
	o, files, err := takeOrder()
	if err != nil {
		return err
	}
	// Also those that nothing here uses again, such as order.Held: Go closes a file that it can collect.
	defer runtime.KeepAlive(files)
	dir, life, control := files[recordFD], files[lifeFD], files[controlFD]
	alive, err := holdAlive(dir)
	if err != nil {
		return err
	}
	defer runtime.KeepAlive(alive)
	stop.In(fmt.Sprintf("/proc/self/fd/%d", recordFD))

	refuse := func(cause Cause, reason string) error {
		stop.At("supervisor-refusal.before")
		_, err := makeMark(dir, supervisorMark, mark{Refused: true, Cause: cause, Reason: reason})
		stop.At("supervisor-refusal.after")
		return err
	}
	if o.Gateway != "" {
		listener, err := net.Listen("tcp", ProxyAddress)
		if err != nil {
			return refuse(CauseOther, fmt.Sprintf("the way to the gateway: %v", err))
		}
		go forward(listener, o.Gateway)
	}
	if err := os.Chdir(o.Directory); err != nil {
		return refuse(CauseFolder, fmt.Sprintf("the folder cannot be entered: %v", err))
	}
	stop.At("supervisor-start-mark.before")
	if o.StartBy != 0 && awakeAndAsleep() > o.StartBy {
		return refuse(CauseExpired, "the time to start was over")
	}
	made, err := makeMark(dir, supervisorMark, mark{})
	if err != nil {
		return err
	}
	if !made {
		return nil
	}
	stop.At("supervisor-start-mark.after")
	if !o.Limited {
		_ = score.Close()
		score = nil
	}
	return run(o, files, score, dir, life, control)
}

// Alone keeps the memory and descriptors of a box's first process from the programs of the box, which
// run as the same user, and its own limits and signals in order. It fails in any other process.
func Alone() error {
	if err := unix.Prctl(unix.PR_SET_DUMPABLE, 0, 0, 0, 0); err != nil {
		return fmt.Errorf("keep to itself: %w", err)
	}
	if os.Getpid() != 1 {
		return errors.New("it is not the first process of a box")
	}
	if err := NoCoreDumps(); err != nil {
		return err
	}
	syscall.Umask(0o022)
	// Taken and dropped: as the first process it gets only signals it has a handler for. The programs it
	// starts have the default for each.
	var dropped []os.Signal
	for n := syscall.Signal(1); n <= 64; n++ {
		switch n {
		case syscall.SIGKILL, syscall.SIGSTOP, syscall.SIGCHLD, syscall.SIGURG:
		default:
			dropped = append(dropped, n)
		}
	}
	signal.Notify(make(chan os.Signal, 1), dropped...)
	if err := handleTheRest(); err != nil {
		return fmt.Errorf("take every signal: %w", err)
	}
	return nil
}

// handleTheRest gives the signals that Go leaves alone a handler. Without one they end this process
// although it is the first: Linux ignores such a signal for a first process only while its main thread
// does not block it, and Go's blocks all for moments. A handler, unlike ignoring, does not go on to
// the programs it starts.
func handleTheRest() error {
	// The kernel's struct sigaction, the same size on amd64 and arm64.
	var action [4]uint64
	call := func(signal syscall.Signal, set, get *[4]uint64) error {
		_, _, errno := unix.RawSyscall6(unix.SYS_RT_SIGACTION, uintptr(signal), uintptr(unsafe.Pointer(set)), uintptr(unsafe.Pointer(get)), 8, 0, 0)
		if errno != 0 {
			return errno
		}
		return nil
	}
	if err := call(syscall.SIGHUP, nil, &action); err != nil {
		return err
	}
	// With the way back from a handler, the flags and the mask of Go's own.
	action[0] = uint64(reflect.ValueOf(handled).Pointer())
	for signal := syscall.Signal(32); signal <= 34; signal++ {
		if err := call(signal, &action, nil); err != nil {
			return err
		}
	}
	return nil
}

// handled is a handler of a signal. It runs on a stack that Go knows nothing of, so it does nothing.
//
//go:nosplit
//go:norace
func handled() {}

// NoCoreDumps sets the limit on core dumps to 0 for this process and all it starts.
func NoCoreDumps() error {
	if err := unix.Setrlimit(unix.RLIMIT_CORE, &unix.Rlimit{}); err != nil {
		return fmt.Errorf("turn core dumps off: %w", err)
	}
	return nil
}

func takeOrder() (order, []*os.File, error) {
	from := os.NewFile(orderFD, "order")
	var o order
	if err := json.NewDecoder(from).Decode(&o); err != nil {
		return o, nil, fmt.Errorf("read the order: %w", err)
	}
	last := firstFreeFD + o.Inherit + o.Held
	if o.Output {
		last++
	}
	if err := closeFrom(last); err != nil {
		return o, nil, fmt.Errorf("close what is not its own: %w", err)
	}
	if err := unix.CloseRange(orderFD, math.MaxUint32, unix.CLOSE_RANGE_CLOEXEC); err != nil {
		return o, nil, fmt.Errorf("close what programs may not have: %w", err)
	}
	files := make([]*os.File, last)
	files[orderFD] = from
	for fd := recordFD; fd < last; fd++ {
		files[fd] = os.NewFile(uintptr(fd), "")
		if files[fd] == nil {
			return o, nil, fmt.Errorf("descriptor %d is not open", fd)
		}
	}
	return o, files, nil
}

// closeFrom closes what came from the programs that made the box: what an exec does not close. All that
// this program opened itself is closed by one. That is left alone, since who opened it may still use
// its number, and would close whatever has the number then.
func closeFrom(first int) error {
	entries, err := os.ReadDir("/proc/self/fd")
	if err != nil {
		return err
	}
	for _, entry := range entries {
		fd, err := strconv.Atoi(entry.Name())
		if err != nil || fd < first {
			continue
		}
		flags, err := unix.FcntlInt(uintptr(fd), unix.F_GETFD, 0)
		// The folder that was just read is gone.
		if err != nil || flags&unix.FD_CLOEXEC != 0 {
			continue
		}
		if err := unix.Close(fd); err != nil {
			return err
		}
	}
	return nil
}

// awakeAndAsleep is a clock that nobody sets and that counts on while the machine sleeps.
func awakeAndAsleep() int64 {
	var t unix.Timespec
	if err := unix.ClockGettime(unix.CLOCK_BOOTTIME, &t); err != nil {
		return math.MaxInt64
	}
	return t.Nano()
}

// startFirstToEnd starts a program that the kernel ends before this process when their box is out of
// memory, so that somebody is left to tell the end. score is this process's own, which a child starts
// with.
func startFirstToEnd(score *os.File, start func() (int, error)) (int, error) {
	own := make([]byte, 16)
	n, err := score.ReadAt(own, 0)
	if err != nil && !errors.Is(err, io.EOF) {
		return 0, err
	}
	if _, err := score.WriteAt([]byte("1000"), 0); err != nil {
		return 0, err
	}
	pid, err := start()
	if _, err := score.WriteAt(own[:n], 0); err != nil {
		fmt.Fprintln(os.Stderr, "the supervisor may end before its programs:", err)
	}
	return pid, err
}

func run(o order, files []*os.File, score, dir, life, control *os.File) error {
	fds := make([]uintptr, 0, 3)
	for _, f := range files[firstFreeFD : firstFreeFD+o.Inherit] {
		fds = append(fds, f.Fd())
	}
	var kept *output
	var end *os.File
	if o.Output {
		from, to, err := os.Pipe()
		if err != nil {
			return writeEnd(dir, ending{NotStarted: true, Cause: CauseNoRoom, Reason: err.Error()})
		}
		end = to
		kept = &output{to: files[firstFreeFD+o.Inherit], room: o.MaxOutput, done: make(chan struct{})}
		kept.from = from
		go kept.keep()
		fds = append(fds, to.Fd(), to.Fd())
	}
	path, err := lookUp(o.Command[0], o.Environment)
	if err != nil {
		return writeEnd(dir, ending{NotStarted: true, Reason: err.Error()})
	}
	start := func() (int, error) {
		return syscall.ForkExec(path, o.Command, &syscall.ProcAttr{
			Env: o.Environment, Files: fds, Sys: &syscall.SysProcAttr{Setsid: true},
		})
	}
	var pid int
	if score != nil {
		pid, err = startFirstToEnd(score, start)
	} else {
		pid, err = start()
	}
	if err != nil {
		e := ending{NotStarted: true, Reason: fmt.Sprintf("start %s: %v", o.Command[0], err)}
		if errors.Is(err, syscall.ENOMEM) || errors.Is(err, syscall.EAGAIN) || errors.Is(err, syscall.ENOSPC) {
			e.Cause = CauseNoRoom
		}
		return writeEnd(dir, e)
	}
	for _, f := range files[firstFreeFD : firstFreeFD+o.Inherit] {
		_ = f.Close()
	}
	if end != nil {
		_ = end.Close()
	}
	stop.At("supervisor-command.after")
	// A launcher that is not there reads it later.
	_, _ = life.Write([]byte{'s'})
	orders := &orders{}
	go orders.obey(control)

	status, err := Await(pid)
	if err != nil {
		return err
	}
	e := ending{End: End{How: Exited, Code: int32(status.ExitStatus())}, Why: orders.why()}
	if status.Signaled() {
		e.End = End{How: Signalled, Code: int32(status.Signal())}
	}
	if err := EndAll(); err != nil {
		return err
	}
	if kept != nil {
		kept.finish()
		stop.At("supervisor-output.before")
		// The end is known all the same, and is told.
		if err := kept.to.Sync(); err != nil {
			fmt.Fprintln(os.Stderr, "the output may not be whole on the disk:", err)
		}
		stop.At("supervisor-output.after")
		e.Dropped = kept.dropped
	}
	stop.At("supervisor-end.before")
	err = writeEnd(dir, e)
	stop.At("supervisor-end.after")
	return err
}

// lookUp finds a program as a shell would, in the environment it gets.
func lookUp(name string, environment []string) (string, error) {
	if strings.Contains(name, "/") {
		return name, nil
	}
	var path string
	for _, entry := range environment {
		if value, ok := strings.CutPrefix(entry, "PATH="); ok {
			path = value
		}
	}
	for _, folder := range filepath.SplitList(path) {
		if folder == "" {
			folder = "."
		}
		found := filepath.Join(folder, name)
		if info, err := os.Stat(found); err == nil && info.Mode().IsRegular() && info.Mode().Perm()&0o111 != 0 {
			return found, nil
		}
	}
	return "", &exec.Error{Name: name, Err: exec.ErrNotFound}
}

// Await reaps all that end in the box until the program does.
func Await(program int) (syscall.WaitStatus, error) {
	for {
		var status syscall.WaitStatus
		pid, err := syscall.Wait4(-1, &status, 0, nil)
		switch {
		case errors.Is(err, syscall.EINTR):
		case err != nil:
			return 0, fmt.Errorf("wait for the program: %w", err)
		case pid == program:
			return status, nil
		}
	}
}

// EndAll ends every process of the box but the first, which calls it.
func EndAll() error {
	for {
		if err := syscall.Kill(-1, syscall.SIGKILL); errors.Is(err, syscall.ESRCH) {
			return nil
		}
		if _, err := syscall.Wait4(-1, nil, 0, nil); errors.Is(err, syscall.ECHILD) {
			return nil
		} else if err != nil && !errors.Is(err, syscall.EINTR) {
			return fmt.Errorf("end what the program left: %w", err)
		}
	}
}

// output keeps the first bytes that a program writes and counts the others.
type output struct {
	from    *os.File
	to      *os.File
	room    uint64
	dropped uint64
	done    chan struct{}
}

// keep takes what comes until nobody can write any more, or finish is called.
func (k *output) keep() {
	defer close(k.done)
	b := make([]byte, 64*1024)
	for {
		n, err := k.from.Read(b)
		k.take(b[:n])
		if err != nil {
			return
		}
	}
}

// finish takes what is still in the pipe when the processes of the box are gone. One outside may have
// the other end too, handed to it over a socket, and what it writes from now on does not count.
func (k *output) finish() {
	_ = k.from.SetReadDeadline(time.Now())
	<-k.done
	left := 0
	// Not by Fd, which makes a read wait whatever its deadline.
	if raw, err := k.from.SyscallConn(); err == nil {
		_ = raw.Control(func(fd uintptr) { left, _ = unix.IoctlGetInt(int(fd), unix.TIOCINQ) })
	}
	// Whoever has the other end outside may have this one too, and take what was counted.
	_ = k.from.SetReadDeadline(time.Now().Add(time.Second))
	b := make([]byte, left)
	n, _ := io.ReadFull(k.from, b)
	k.take(b[:n])
	_ = k.from.Close()
}

func (k *output) take(b []byte) {
	taken := b[:min(uint64(len(b)), k.room)]
	written := 0
	if len(taken) > 0 {
		// What a full disk does not take is dropped, so that the program is not held up.
		written, _ = k.to.Write(taken)
	}
	k.room -= uint64(written)
	k.dropped += uint64(len(b) - written)
}

// orders are the signals the launcher sends.
type orders struct {
	mu   sync.Mutex
	last string
}

// why is the last reason that came.
func (s *orders) why() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.last
}

func (s *orders) obey(control io.Reader) {
	lines := bufio.NewScanner(control)
	for lines.Scan() {
		var line signalOrder
		if err := json.Unmarshal(lines.Bytes(), &line); err != nil {
			fmt.Fprintln(os.Stderr, "a signal that is none:", err)
			continue
		}
		if line.Why != "" {
			s.mu.Lock()
			s.last = line.Why
			s.mu.Unlock()
		}
		// Every process but this one. There is none when all have just ended.
		_ = syscall.Kill(-1, syscall.Signal(line.Signal))
		if line.KillAfterMS != 0 {
			time.AfterFunc(time.Duration(line.KillAfterMS)*time.Millisecond, func() { _ = syscall.Kill(-1, syscall.SIGKILL) })
		}
	}
}
