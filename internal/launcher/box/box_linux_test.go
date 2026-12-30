package box_test

import (
	"fmt"
	"log/slog"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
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
	return makerWith(t, box.Tools{})
}

func makerWith(t *testing.T, tools box.Tools) *box.Maker {
	t.Helper()
	if tools.Bubblewrap == "" {
		// make package-apparmor names that of the package.
		tools.Bubblewrap = os.Getenv("ADAM_BWRAP")
	}
	m, err := box.NewMaker(tools, slog.Default())
	require.NoError(t, err)
	t.Cleanup(func() { _ = m.Close() })
	return m
}

// supervisorPath is where a box has the program that makes it, which is this test.
const supervisorPath = "/run/adam/supervisor"

func probing(args ...string) []string {
	return append([]string{supervisorPath, "probe"}, args...)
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
		s := start(t, box.Spec{Command: []string{"sh", "-c", "trap '' TERM; echo ready; kill -STOP $$"}})
		require.Eventually(t, func() bool { return s.printed(t) == "ready\n" }, patience, time.Millisecond)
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

func TestBox_ItsProgramHasNoKeyOfThePerson(t *testing.T) {
	// One keyring belongs to a thread, and what it starts.
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	name := "adam-box-test-" + strconv.Itoa(os.Getpid())
	of, err := unix.KeyctlGetKeyringID(unix.KEY_SPEC_USER_KEYRING, true)
	require.NoError(t, err)
	inUser, err := unix.AddKey("user", name, []byte("of the user"), unix.KEY_SPEC_USER_KEYRING)
	require.NoError(t, err)
	defer func() { _, _ = unix.KeyctlInt(unix.KEYCTL_UNLINK, inUser, unix.KEY_SPEC_USER_KEYRING, 0, 0) }()
	_, err = unix.KeyctlInt(unix.KEYCTL_JOIN_SESSION_KEYRING, 0, 0, 0, 0)
	require.NoError(t, err)
	_, err = unix.AddKey("user", name, []byte("of the session"), unix.KEY_SPEC_SESSION_KEYRING)
	require.NoError(t, err)

	command := probing("key", name, strconv.Itoa(of))
	self, err := os.Executable()
	require.NoError(t, err)
	out, err := exec.Command(self, command[1:]...).CombinedOutput()
	require.NoError(t, err)
	assert.Equal(t, "session: of the session\nuser: of the user\nnamed in /proc/keys\n", string(out), "the control: outside a box each way works")
	s := start(t, box.Spec{Command: command})
	require.Equal(t, exited(0), s.wait(t).End)
	assert.Empty(t, s.printed(t))
}

func TestBox_MakesOnlySocketsThatItsWallsHold(t *testing.T) {
	s := start(t, box.Spec{Command: probing("sockets")})
	require.Equal(t, exited(0), s.wait(t).End)
	want := ""
	for _, family := range []int{unix.AF_UNIX, unix.AF_INET, unix.AF_INET6, unix.AF_NETLINK} {
		want += fmt.Sprintln(family, false, false)
	}
	assert.Equal(t, want+fmt.Sprintln(unix.AF_PACKET, true, true)+fmt.Sprintln(unix.AF_VSOCK, true, true)+"io_uring true\n", s.printed(t))
}

func TestBox_TakesNoSystemCallOfAnotherArchitecture(t *testing.T) {
	if runtime.GOARCH != "amd64" {
		t.Skip("only amd64 has other numbers that this can try")
	}
	for _, kind := range []string{"32-bit", "x32"} {
		t.Run(kind, func(t *testing.T) {
			t.Parallel()
			self, err := os.Executable()
			require.NoError(t, err)
			control := exec.Command(self, "probe", "other-numbers", kind)
			if out, _ := control.CombinedOutput(); control.ProcessState.ExitCode() != 3 {
				t.Skipf("this kernel does not take them outside a box either: %.200s", out)
			}
			s := start(t, box.Spec{Command: probing("other-numbers", kind)})
			assert.Equal(t, exited(0), s.wait(t).End)
			assert.Equal(t, "true\n", s.printed(t), "it is not said that there is no such call")
		})
	}
}

func TestBox_ItsProgramSetsNoLimitOfTheSupervisor(t *testing.T) {
	s := start(t, box.Spec{Command: probing("limit-the-first")})
	assert.Equal(t, exited(0), s.wait(t).End)
	assert.Equal(t, strings.Repeat("true\n", 6), s.printed(t))
}

func TestBox_ItsSupervisorIsNoFileOfTheBox(t *testing.T) {
	// A folder that takes the place at which the launcher's program is on the machine.
	self, err := os.Executable()
	require.NoError(t, err)
	folder := t.TempDir()
	require.NoError(t, os.WriteFile(filepath.Join(folder, filepath.Base(self)), []byte("#!/bin/sh\necho x > /work/taken\n"), 0o700))
	work := t.TempDir()
	mount := func(path, target string) box.Mount {
		f, err := os.OpenFile(path, unix.O_PATH, 0)
		require.NoError(t, err)
		t.Cleanup(func() { _ = f.Close() })
		return box.Mount{Target: target, File: f, Writable: true}
	}
	s := start(t, box.Spec{Command: []string{"echo", "hi"}, Mounts: []box.Mount{mount(work, "/work"), mount(folder, filepath.Dir(self))}})
	assert.Equal(t, exited(0), s.wait(t).End, "%s", s.Notes())
	assert.Equal(t, "hi\n", s.printed(t))
	assert.NoFileExists(t, filepath.Join(work, "taken"))

	for _, target := range []string{"/", "/run", "/run/adam", supervisorPath, supervisorPath + "/x", "/work/../run", "work"} {
		r, err := box.Make(filepath.Join(t.TempDir(), "a.1"))
		require.NoError(t, err)
		err = maker(t).Start(r, box.Spec{Command: []string{"true"}, Mounts: []box.Mount{mount(folder, target)}}, func() {}, func() {})
		assert.Error(t, err, target)
	}
}

func TestBox_HoldsWhatItIsGivenToHold(t *testing.T) {
	path := filepath.Join(t.TempDir(), "lock")
	free := func() bool {
		f, err := os.Create(path)
		require.NoError(t, err)
		defer f.Close()
		return unix.Flock(int(f.Fd()), unix.LOCK_EX|unix.LOCK_NB) == nil
	}
	held, err := os.Create(path)
	require.NoError(t, err)
	require.NoError(t, unix.Flock(int(held.Fd()), unix.LOCK_SH))
	s := start(t, box.Spec{Command: []string{"sleep", "600"}, Held: []*os.File{held}})
	require.NoError(t, held.Close())
	s.running(t)
	// The supervisor of these tests collects its memory all the time.
	for range 50 {
		require.False(t, free(), "the box let go of it")
		time.Sleep(10 * time.Millisecond)
	}
	require.NoError(t, s.Kill())
	s.wait(t)
	assert.True(t, free(), "the control")
}

func TestBox_EndsWhoeverElseHasItsOutput(t *testing.T) {
	folder := t.TempDir()
	listener, err := net.Listen("unix", filepath.Join(folder, "s"))
	require.NoError(t, err)
	defer listener.Close()
	mounted, err := os.OpenFile(folder, unix.O_PATH, 0)
	require.NoError(t, err)
	defer mounted.Close()
	s := start(t, box.Spec{Command: probing("hand-over", "/work/s"), Mounts: []box.Mount{{Target: "/work", File: mounted}}})
	conn, err := listener.Accept()
	require.NoError(t, err)
	defer conn.Close()
	control := make([]byte, unix.CmsgSpace(4))
	_, n, _, _, err := conn.(*net.UnixConn).ReadMsgUnix(make([]byte, 1), control)
	require.NoError(t, err)
	messages, err := unix.ParseSocketControlMessage(control[:n])
	require.NoError(t, err)
	taken, err := unix.ParseUnixRights(&messages[0])
	require.NoError(t, err)
	defer unix.Close(taken[0])
	assert.Equal(t, exited(0), s.wait(t).End)
	assert.Equal(t, "before\n", s.printed(t))
}

func TestBox_TellsItsEndAlsoWhenTheOutputIsNotOnTheDisk(t *testing.T) {
	// The kernel brings nothing of it to a disk, and says so.
	output, err := os.OpenFile(os.DevNull, os.O_WRONLY, 0)
	require.NoError(t, err)
	defer output.Close()
	require.Error(t, output.Sync(), "the control")
	r, err := box.Make(filepath.Join(t.TempDir(), "a.1"))
	require.NoError(t, err)
	ended := make(chan struct{})
	require.NoError(t, maker(t).Start(r, box.Spec{
		Command: []string{"sh", "-c", "echo x; exit 5"}, Environment: []string{"PATH=/usr/bin"}, Directory: "/tmp", Output: output, MaxOutput: 10,
		Inherit: []*os.File{output},
	}, func() {}, func() { close(ended) }))
	<-ended
	state, err := r.State()
	require.NoError(t, err)
	assert.Equal(t, exited(5), state.End)
}

func TestBox_HoldsItsMemory(t *testing.T) {
	const limit = 64 << 20
	for name, tt := range map[string]struct {
		script string
		want   []box.End
	}{
		// The kernel may end the shell too.
		"of its programs":            {"head -c 300M /dev/zero | tail", []box.End{exited(137), {How: box.Signalled, Code: 9}}},
		"in the shared memory":       {"head -c 300M /dev/zero > /dev/shm/f", []box.End{exited(1)}},
		"in the folder /tmp":         {"head -c 300M /dev/zero > /tmp/f", []box.End{exited(1)}},
		"in both":                    {"head -c 300M /dev/zero > /tmp/f; head -c 300M /dev/zero > /dev/shm/f", []box.End{exited(1)}},
		"of many programs":           {"for n in 1 2 3 4 5 6 7 8; do head -c 300M /dev/zero | tail & done; wait", []box.End{exited(0), {How: box.Signalled, Code: 9}}},
		"when less is enough for it": {"head -c 30M /dev/zero > /tmp/f", []box.End{exited(0)}},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			s := start(t, box.Spec{Command: []string{"sh", "-c", tt.script}, MaxMemory: limit})
			assert.Contains(t, tt.want, s.wait(t).End, "%s; %s", s.printed(t), s.Notes())
		})
	}
}

func TestBox_ItsProgramsEndBeforeTheSupervisor(t *testing.T) {
	// The supervisor takes its own score back just after the start.
	const script = `n=0; while [ $n -lt 500 ] && [ "$(cat /proc/1/oom_score_adj)" = 1000 ]; do n=$((n+1)); sleep 0.01; done
cat /proc/self/oom_score_adj /proc/1/oom_score_adj`
	s := start(t, box.Spec{Command: []string{"sh", "-c", script}, MaxMemory: 64 << 20})
	require.Equal(t, exited(0), s.wait(t).End)
	scores := strings.Fields(s.printed(t))
	require.Len(t, scores, 2)
	assert.Equal(t, "1000", scores[0])
	first, err := strconv.Atoi(scores[1])
	require.NoError(t, err)
	assert.Less(t, first, 1000)
}

func TestBox_ItsEndForWantOfMemoryIsKnownWithoutTheSupervisor(t *testing.T) {
	for name, tt := range map[string]struct {
		script string
		want   box.End
	}{
		// The kernel tells of what it ended some milliseconds later, as it does so at most a hundred times a second.
		"after the kernel ended a program":   {"head -c 300M /dev/zero | tail; sleep 0.5; echo; sleep 600", box.End{How: box.Signalled, Code: 9}},
		"the control: when it ended nothing": {"echo; sleep 600", box.End{How: box.Lost}},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			var s started
			// The kernel may end the shell too, and then the supervisor tells that end itself.
			require.Eventually(t, func() bool {
				s = start(t, box.Spec{Command: []string{"sh", "-c", tt.script}, MaxMemory: 64 << 20})
				for {
					select {
					case <-s.ended:
						return false
					case <-time.After(5 * time.Millisecond):
						if s.printed(t) != "" {
							return true
						}
					}
				}
			}, patience, time.Millisecond)
			// As the kernel does when it ends the supervisor too.
			require.NoError(t, s.Kill())
			assert.Equal(t, tt.want, s.wait(t).End)
			// It is on the disk, for the next launcher too.
			state, err := s.State()
			require.NoError(t, err)
			assert.Equal(t, tt.want, state.End)
		})
	}
}

func TestMaker_RefusesALimitThatItCannotHold(t *testing.T) {
	r, err := box.Make(filepath.Join(t.TempDir(), "a.1"))
	require.NoError(t, err)
	without := makerWith(t, box.Tools{SystemdRun: "/usr/bin/false"})
	err = without.Start(r, box.Spec{Command: []string{"true"}, MaxMemory: 1 << 30}, func() {}, func() {})
	require.ErrorIs(t, err, box.ErrNoLimits)
	ended := make(chan struct{})
	null, err := os.Open(os.DevNull)
	require.NoError(t, err)
	defer null.Close()
	spec := box.Spec{Command: []string{"true"}, Environment: []string{"PATH=/usr/bin:/bin"}, Directory: "/tmp", Inherit: []*os.File{null, null, null}}
	require.NoError(t, without.Start(r, spec, func() {}, func() { close(ended) }))
	<-ended
	state, err := r.State()
	require.NoError(t, err)
	assert.Equal(t, exited(0), state.End, "the control: one without a limit starts")
}

func TestMaker_StartsNothingThatPATHLeadsTo(t *testing.T) {
	folder, taken := t.TempDir(), filepath.Join(t.TempDir(), "taken")
	for _, name := range []string{"bwrap", "systemd-run", "busctl", "true"} {
		require.NoError(t, os.WriteFile(filepath.Join(folder, name), []byte("#!/bin/sh\necho \"$0\" >> "+taken+"\n"), 0o700))
	}
	t.Setenv("PATH", folder+":"+os.Getenv("PATH"))
	m := maker(t)
	other := exec.Command("/usr/bin/sleep", "600")
	require.NoError(t, other.Start())
	defer func() { _, _ = other.Process.Kill(), other.Wait() }()
	// Where this test is in a service, that is left where it is.
	_ = m.Weigh(other.Process.Pid, "adam-test", 100)
	s := start(t, box.Spec{Command: []string{"/usr/bin/true"}})
	assert.Equal(t, exited(0), s.wait(t).End)
	assert.NoFileExists(t, taken)
	_, err := box.NewMaker(box.Tools{Bubblewrap: "bwrap"}, slog.Default())
	assert.ErrorContains(t, err, "not an absolute path")
}

func TestBox_HasItsWeightAndALimitOnProcesses(t *testing.T) {
	s := start(t, box.Spec{Command: []string{"sleep", "600"}, CPUWeight: 321})
	s.running(t)
	group := groupOf(t, s.Path())
	b, err := os.ReadFile(filepath.Join("/sys/fs/cgroup", group, "cpu.weight"))
	require.NoError(t, err)
	assert.Equal(t, "321\n", string(b))
	b, err = os.ReadFile(filepath.Join("/sys/fs/cgroup", group, "pids.max"))
	require.NoError(t, err)
	assert.Equal(t, "4096\n", string(b))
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
