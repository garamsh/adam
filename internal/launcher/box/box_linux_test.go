package box_test

import (
	"log/slog"
	"net"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/box"
)

const patience = 20 * time.Second

func maker(t *testing.T) *box.Maker {
	t.Helper()
	m, err := box.NewMaker(slog.Default())
	require.NoError(t, err)
	t.Cleanup(func() { _ = m.Close() })
	return m
}

func probing(args ...string) []string {
	self, _ := os.Executable()
	return append([]string{self, "probe"}, args...)
}

// started is a box that was started, with the file of its output.
type started struct {
	box.Record
	output  string
	changed chan struct{}
	ended   chan struct{}
}

func start(t *testing.T, spec box.Spec) started {
	t.Helper()
	folder := t.TempDir()
	r, err := box.Make(filepath.Join(folder, "a.1"))
	require.NoError(t, err)
	s := started{Record: r, output: filepath.Join(folder, "output"), changed: make(chan struct{}, 8), ended: make(chan struct{})}
	output, err := os.Create(s.output)
	require.NoError(t, err)
	defer output.Close()
	null, err := os.Open(os.DevNull)
	require.NoError(t, err)
	defer null.Close()
	spec.Inherit, spec.Output = []*os.File{null}, output
	if spec.MaxOutput == 0 {
		spec.MaxOutput = 1 << 20
	}
	if spec.Directory == "" {
		spec.Directory = "/tmp"
	}
	if spec.Environment == nil {
		spec.Environment = []string{"PATH=/usr/bin:/bin"}
	}
	require.NoError(t, maker(t).Start(r, spec, func() { s.changed <- struct{}{} }, func() { close(s.ended) }))
	t.Cleanup(func() { _ = s.Kill() })
	return s
}

func (s started) wait(t *testing.T) box.State {
	t.Helper()
	select {
	case <-s.ended:
	case <-time.After(patience):
		require.FailNow(t, "the box did not end", "%s", s.Notes())
	}
	state, err := s.State()
	require.NoError(t, err)
	return state
}

func (s started) running(t *testing.T) {
	t.Helper()
	select {
	case <-s.changed:
	case <-time.After(patience):
		require.FailNow(t, "the program did not start", "%s", s.Notes())
	}
	state, err := s.State()
	require.NoError(t, err)
	require.Equal(t, box.Running, state.Phase)
}

func (s started) printed(t *testing.T) string {
	t.Helper()
	b, err := os.ReadFile(s.output)
	require.NoError(t, err)
	return string(b)
}

func exited(code int32) box.End { return box.End{How: box.Exited, Code: code} }

func TestBox_TellsHowItsProgramEnded(t *testing.T) {
	tests := []struct {
		name    string
		command []string
		want    box.State
	}{
		{"with a status", []string{"sh", "-c", "exit 7"}, box.State{Phase: box.Ended, End: exited(7)}},
		{"with a status that looks like a signal", []string{"sh", "-c", "exit 137"}, box.State{Phase: box.Ended, End: exited(137)}},
		{"by a signal", []string{"sh", "-c", "kill -TERM $$"}, box.State{Phase: box.Ended, End: box.End{How: box.Signalled, Code: 15}}},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			assert.Equal(t, tt.want, start(t, box.Spec{Command: tt.command}).wait(t))
		})
	}
}

func TestBox_KeepsTheFirstOutputAndCountsTheRest(t *testing.T) {
	s := start(t, box.Spec{Command: []string{"sh", "-c", "printf 0123456789; printf abc >&2"}, MaxOutput: 11})
	assert.Equal(t, box.State{Phase: box.Ended, End: exited(0), Dropped: 2}, s.wait(t))
	assert.Equal(t, "0123456789a", s.printed(t))
}

func TestBox_EndsWithAllItsProcesses(t *testing.T) {
	// A process that left the session and the group holds the output open, so the box ends only with it.
	s := start(t, box.Spec{Command: []string{"sh", "-c", "setsid sleep 600 & echo left"}})
	assert.Equal(t, exited(0), s.wait(t).End)
	assert.Equal(t, "left\n", s.printed(t))
}

func TestBox_StartsNothing(t *testing.T) {
	t.Run("where the folder is not there", func(t *testing.T) {
		state := start(t, box.Spec{Command: []string{"true"}, Directory: "/nowhere"}).wait(t)
		assert.Equal(t, box.NotStarted, state.Phase)
		assert.Equal(t, box.CauseFolder, state.Cause)
	})
	t.Run("when the time is over", func(t *testing.T) {
		state := start(t, box.Spec{Command: []string{"true"}, StartWithin: 1}).wait(t)
		assert.Equal(t, box.NotStarted, state.Phase)
		assert.Equal(t, box.CauseExpired, state.Cause)
	})
	t.Run("without the program", func(t *testing.T) {
		state := start(t, box.Spec{Command: []string{"no-such-program"}}).wait(t)
		assert.Equal(t, box.NotStarted, state.Phase)
		assert.Contains(t, state.Reason, "no-such-program")
	})
}

func TestBox_ItsProgramHasNoDescriptorButItsOwn(t *testing.T) {
	folder, err := os.OpenFile(t.TempDir(), unix.O_PATH, 0)
	require.NoError(t, err)
	defer folder.Close()
	held, err := os.Create(filepath.Join(t.TempDir(), "held"))
	require.NoError(t, err)
	defer held.Close()
	s := start(t, box.Spec{
		Command: probing("descriptors"), Held: []*os.File{held},
		Mounts: []box.Mount{{Target: "/work", File: folder, Writable: true}, {Target: "/run/data", Data: []byte("x")}},
	})
	require.Equal(t, exited(0), s.wait(t).End)
	lines := strings.Split(strings.TrimSpace(s.printed(t)), "\n")
	require.Len(t, lines, 3, "%s", lines)
	assert.Equal(t, "0 /dev/null", lines[0])
	assert.Regexp(t, `^1 pipe:`, lines[1])
	assert.Regexp(t, `^2 pipe:`, lines[2])
}

func TestBox_ItsProgramTakesNothingFromTheSupervisor(t *testing.T) {
	s := start(t, box.Spec{Command: probing("steal", "1")})
	require.Equal(t, exited(0), s.wait(t).End)
	assert.Empty(t, s.printed(t), "ways to the supervisor that worked")

	// The control: each way works on a process that does not keep to itself.
	s = start(t, box.Spec{Command: probing("steal-from-a-child")})
	require.Equal(t, exited(0), s.wait(t).End)
	for _, way := range []string{
		"list /proc/pid/fd", "open /proc/pid/fd", "open /proc/pid/mem", "read /proc/pid/environ", "follow /proc/pid/cwd",
		"pidfd_getfd", "process_vm_readv", "ptrace",
	} {
		assert.Contains(t, s.printed(t), way)
	}
}

func TestBox_NoSignalFromInsideBringsTheSupervisorDown(t *testing.T) {
	s := start(t, box.Spec{Command: append([]string{"sh", "-c", `"$@"; exit 3`, "sh"}, probing("signal-the-first")...)})
	assert.Equal(t, exited(3), s.wait(t).End)
	assert.Equal(t, "still here\n", s.printed(t))

	// The moments in which a signal without a handler ends the first process are short, so many boxes
	// try many times.
	for range 8 {
		t.Run("with those that Go does not handle", func(t *testing.T) {
			t.Parallel()
			s := start(t, box.Spec{Command: probing("flood-the-first")})
			assert.Equal(t, exited(0), s.wait(t).End)
			assert.Equal(t, "still here\n", s.printed(t))
		})
	}
}

func TestBox_IsNeverTakenForLostWhileItRuns(t *testing.T) {
	// A supervisor that let go of its lock too early would show for some milliseconds only, so nothing
	// here waits between two looks.
	for range 8 {
		t.Run("", func(t *testing.T) {
			t.Parallel()
			for range 15 {
				s := start(t, box.Spec{Command: []string{"echo", "hi"}})
				state := box.State{}
				for state.Phase != box.Ended {
					var err error
					state, err = s.State()
					require.NoError(t, err)
				}
				require.Equal(t, exited(0), state.End)
				<-s.ended
			}
		})
	}
}

func TestBox_ItsProgramsHaveTheDefaultForEverySignal(t *testing.T) {
	s := start(t, box.Spec{Command: []string{"cat", "/proc/self/status"}})
	require.Equal(t, exited(0), s.wait(t).End)
	assert.Len(t, regexp.MustCompile(`Sig(Blk|Ign|Cgt):\s0{16}\n`).FindAllString(s.printed(t), -1), 3, "%s", s.printed(t))
}

func TestBox_AnEndThatNobodySawIsLost(t *testing.T) {
	s := start(t, box.Spec{Command: []string{"sleep", "600"}})
	s.running(t)
	require.NoError(t, s.Kill())
	assert.Equal(t, box.State{Phase: box.Ended, End: box.End{How: box.Lost}}, s.wait(t))
}

func TestBox_Signal(t *testing.T) {
	t.Run("reaches every process and its reason is kept", func(t *testing.T) {
		s := start(t, box.Spec{Command: []string{"sh", "-c", "trap 'echo asked; exit 4' TERM; sleep 600 & wait"}})
		s.running(t)
		// The trap is there when the shell sleeps, which nothing tells, so the signal goes until it is seen.
		require.Eventually(t, func() bool {
			require.NoError(t, s.Signal(unix.SIGTERM, 0, "cancel"))
			state, err := s.State()
			require.NoError(t, err)
			return state.Phase == box.Ended
		}, patience, 50*time.Millisecond)
		assert.Equal(t, "cancel", s.wait(t).Why)
	})
	t.Run("kills what is left, also what was stopped", func(t *testing.T) {
		s := start(t, box.Spec{Command: []string{"sh", "-c", "trap '' TERM; kill -STOP $$"}})
		s.running(t)
		require.NoError(t, s.Signal(unix.SIGTERM, 300*time.Millisecond, "halt"))
		assert.Equal(t, box.State{Phase: box.Ended, End: box.End{How: box.Signalled, Code: 9}, Why: "halt"}, s.wait(t))
	})
	t.Run("of a box that has ended changes nothing", func(t *testing.T) {
		s := start(t, box.Spec{Command: []string{"true"}})
		s.wait(t)
		require.NoError(t, s.Signal(unix.SIGTERM, 0, "cancel"))
		state, err := s.State()
		require.NoError(t, err)
		assert.Equal(t, box.State{Phase: box.Ended, End: exited(0)}, state)
	})
}

func TestRecord_Settle(t *testing.T) {
	r, err := box.Make(filepath.Join(t.TempDir(), "a.1"))
	require.NoError(t, err)
	state, err := r.State()
	require.NoError(t, err)
	require.Equal(t, box.Waiting, state.Phase)

	want := box.State{Phase: box.NotStarted, Cause: box.CauseCancelled, Reason: "a stop came first"}
	state, err = r.Settle(box.CauseCancelled, "a stop came first")
	require.NoError(t, err)
	assert.Equal(t, want, state)
	state, err = r.Settle(box.CauseAsked, "asked")
	require.NoError(t, err)
	assert.Equal(t, want, state, "the first word stays")

	// A supervisor that comes late starts nothing.
	marker := t.TempDir()
	folder, err := os.OpenFile(marker, unix.O_PATH, 0)
	require.NoError(t, err)
	defer folder.Close()
	ended := make(chan struct{})
	require.NoError(t, maker(t).Start(r, box.Spec{
		Command: []string{"touch", "/work/ran"}, Environment: []string{"PATH=/usr/bin"}, Directory: "/",
		Mounts: []box.Mount{{Target: "/work", File: folder, Writable: true}},
	}, func() {}, func() { close(ended) }))
	<-ended
	assert.NoFileExists(t, filepath.Join(marker, "ran"))
	state, err = r.State()
	require.NoError(t, err)
	assert.Equal(t, want, state)

	_, err = box.Make(r.Path())
	assert.ErrorIs(t, err, box.ErrExists)
}

func TestRecord_RepairOfOneThatACrashCutShort(t *testing.T) {
	path := filepath.Join(t.TempDir(), "a.1")
	require.NoError(t, os.Mkdir(path, 0o700))
	require.NoError(t, os.WriteFile(filepath.Join(path, "mark-supervisor"), nil, 0o600))
	require.NoError(t, box.At(path).Repair())
	state, err := box.At(path).Settle(box.CauseAsked, "asked")
	require.NoError(t, err)
	assert.Equal(t, box.NotStarted, state.Phase)
}

func TestBox_HasNoNetworkAndNoSocketOfTheMachine(t *testing.T) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	require.NoError(t, err)
	defer listener.Close()
	abstract, err := net.Listen("unix", "@adam-box-test")
	require.NoError(t, err)
	defer abstract.Close()
	for _, to := range [][]string{{"tcp", listener.Addr().String()}, {"unix", "@adam-box-test"}} {
		conn, err := net.Dial(to[0], to[1])
		require.NoError(t, err, "the control: outside a box it is reached")
		_ = conn.Close()
		s := start(t, box.Spec{Command: probing("dial", to[0], to[1])})
		assert.Equal(t, exited(1), s.wait(t).End, "%s: %s", to, s.printed(t))
	}
}

func TestBox_Gateway(t *testing.T) {
	folder := t.TempDir()
	listener, err := net.Listen("unix", filepath.Join(folder, "s"))
	require.NoError(t, err)
	defer listener.Close()
	reached := make(chan string, 1)
	go func() {
		conn, err := listener.Accept()
		if err != nil {
			return
		}
		b := make([]byte, 5)
		_, _ = conn.Read(b)
		_, _ = conn.Write([]byte("back"))
		_ = conn.Close()
		reached <- string(b)
	}()
	mounted, err := os.OpenFile(folder, unix.O_PATH, 0)
	require.NoError(t, err)
	defer mounted.Close()
	s := start(t, box.Spec{
		Command: []string{"bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/3128; printf hello >&3; cat <&3"},
		Gateway: "/run/gateway/s", Mounts: []box.Mount{{Target: "/run/gateway", File: mounted}},
	})
	require.Equal(t, exited(0), s.wait(t).End, s.printed(t))
	assert.Equal(t, "back", s.printed(t))
	assert.Equal(t, "hello", <-reached)
}

func TestBox_ItsProgramWritesOnlyWhereItMay(t *testing.T) {
	yes, no := t.TempDir(), t.TempDir()
	writable, err := os.OpenFile(yes, unix.O_PATH, 0)
	require.NoError(t, err)
	defer writable.Close()
	readOnly, err := os.OpenFile(no, unix.O_PATH, 0)
	require.NoError(t, err)
	defer readOnly.Close()
	script := `for f in /work/f /tmp/f /dev/shm/f; do echo x > $f || echo "refused $f"; done
for f in /look/f /f /etc/f /usr/f /dev/f /run/f; do echo x > $f && echo "written $f"; done; true`
	s := start(t, box.Spec{
		Command: []string{"sh", "-c", script},
		Mounts:  []box.Mount{{Target: "/work", File: writable, Writable: true}, {Target: "/look", File: readOnly}, {Target: "/run/x", Data: []byte("x")}},
	})
	require.Equal(t, exited(0), s.wait(t).End)
	assert.NotContains(t, s.printed(t), "written")
	assert.NotContains(t, s.printed(t), "refused")
	assert.FileExists(t, filepath.Join(yes, "f"))
}

func TestBox_ItsProgramHasTheRightsOfNobodyElse(t *testing.T) {
	s := start(t, box.Spec{Command: []string{"sh", "-c", "unshare -U true && echo a new namespace; grep -E '^(CapEff|CapPrm|CapBnd|NoNewPrivs)' /proc/self/status; umask"}})
	require.Equal(t, exited(0), s.wait(t).End)
	printed := s.printed(t)
	assert.NotContains(t, printed, "a new namespace")
	assert.Equal(t, 3, strings.Count(printed, ":\t0000000000000000"), printed)
	assert.Contains(t, printed, "NoNewPrivs:\t1")
	assert.Contains(t, printed, "0022")
}

func TestBox_EveryProcessHasCoreDumpsOff(t *testing.T) {
	// Of this test too, since a limit that is 0 already proves nothing.
	var limit unix.Rlimit
	require.NoError(t, unix.Getrlimit(unix.RLIMIT_CORE, &limit))
	limit.Cur = limit.Max
	require.NotZero(t, limit.Cur)
	require.NoError(t, unix.Setrlimit(unix.RLIMIT_CORE, &limit))
	s := start(t, box.Spec{Command: probing("limits")})
	require.Equal(t, exited(0), s.wait(t).End)
	assert.Equal(t, "Max core file size 0 0 bytes", s.printed(t))
}

func TestBox_ItsProgramHasNoKeyOfThePersonsSession(t *testing.T) {
	_, err := unix.AddKey("user", "adam-box-test", []byte("secret"), unix.KEY_SPEC_SESSION_KEYRING)
	require.NoError(t, err)
	_, err = unix.KeyctlSearch(unix.KEY_SPEC_SESSION_KEYRING, "user", "adam-box-test", 0)
	require.NoError(t, err, "the control: outside a box it is found")
	s := start(t, box.Spec{Command: probing("key", "adam-box-test")})
	require.Equal(t, exited(0), s.wait(t).End)
	assert.Equal(t, "no key\n", s.printed(t))
}

func TestBox_HoldsItsMemory(t *testing.T) {
	s := start(t, box.Spec{Command: []string{"sh", "-c", "head -c 300M /dev/zero > /dev/shm/f"}, MaxMemory: 64 << 20})
	state := s.wait(t)
	assert.NotEqual(t, exited(0), state.End)
	s = start(t, box.Spec{Command: []string{"sh", "-c", "head -c 30M /dev/zero > /dev/shm/f"}, MaxMemory: 64 << 20})
	assert.Equal(t, exited(0), s.wait(t).End, "the control: less memory is there")
}

func TestBox_HasItsWeight(t *testing.T) {
	s := start(t, box.Spec{Command: []string{"sleep", "600"}, CPUWeight: 321})
	s.running(t)
	group := groupOf(t, s.Path())
	b, err := os.ReadFile(filepath.Join("/sys/fs/cgroup", group, "cpu.weight"))
	require.NoError(t, err)
	assert.Equal(t, "321\n", string(b))
}

// groupOf is the control group of the box that has the folder open.
func groupOf(t *testing.T, folder string) string {
	t.Helper()
	lock := unix.Flock_t{Type: unix.F_WRLCK}
	f, err := os.OpenFile(filepath.Join(folder, "alive"), os.O_RDWR, 0)
	require.NoError(t, err)
	defer f.Close()
	require.NoError(t, unix.FcntlFlock(f.Fd(), unix.F_GETLK, &lock))
	require.NotEqual(t, int16(syscall.F_UNLCK), lock.Type)
	b, err := os.ReadFile(filepath.Join("/proc", strconv.Itoa(int(lock.Pid)), "cgroup"))
	require.NoError(t, err)
	return strings.TrimSpace(strings.TrimPrefix(string(b), "0::"))
}
