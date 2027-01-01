package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"maps"
	"net"
	"os"
	"os/exec"
	"slices"
	"strconv"
	"syscall"
	"time"

	"google.golang.org/grpc/codes"
	grpcstatus "google.golang.org/grpc/status"
	"google.golang.org/protobuf/proto"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
)

// programs are the paths of the core, the launcher and, where the launcher is to be told, bubblewrap.
type programs struct {
	core, launcher, bubblewrap string
	// keptFor, in seconds, is given to the core and the launcher. 0: nothing is said to them.
	keptFor int64
}

// keeping adds to a program's arguments how long things are kept.
func (p programs) keeping(cmd *exec.Cmd) {
	if p.keptFor != 0 {
		cmd.Args = append(cmd.Args, "--keep-for", strconv.FormatInt(p.keptFor, 10))
	}
}

const noApproval = "No approval stands: what the agent asks for is done, and nobody is asked first."

// probe is what one look at the core found.
type probe struct {
	// core says which start of the core was asked.
	core     int
	status   *bodyv1alpha1.Status
	revision uint64
	// refused is set when the core will not take the spec.
	refused error
	// failed is why the core did not take the spec this time.
	failed string
}

// supervision runs the two programs of one body until it is stopped.
type supervision struct {
	app    App
	body   bodyFolder
	client *client
	spec   []byte

	core, launcher process
	// starts counts the starts of the core.
	starts     int
	answered   time.Time
	configured bool
	// launcherSeen is set when the core said that this start of the launcher answers it.
	launcherSeen bool
	// said holds the reasons for not taking the spec that the person was told.
	said map[string]bool
}

// supervise starts the launcher and the core, gives the core the spec, and starts each again when it
// dies or hangs, until ctx ends or `adam stop` asks.
func (a App) supervise(ctx context.Context, body bodyFolder, spec *bodyv1alpha1.Spec, keys map[string][]byte, programs programs) error {
	encoded, err := proto.MarshalOptions{Deterministic: true}.Marshal(spec)
	if err != nil {
		return fmt.Errorf("encode the spec: %w", err)
	}
	needed := []string{programs.core, programs.launcher}
	if programs.bubblewrap != "" {
		needed = append(needed, programs.bubblewrap)
	}
	for _, program := range needed {
		if _, err := os.Stat(program); err != nil {
			return fmt.Errorf("a program of adam is missing: %w", err)
		}
	}
	if err := body.make(); err != nil {
		return err
	}
	held, err := holdBody(body)
	if err != nil {
		return err
	}
	defer held.Close()
	// A core or a launcher whose `adam run` died may still be there. A second one beside it would
	// take its socket away, and nobody could reach the first.
	for _, socket := range []string{body.bodySocket(), body.launcherSocket()} {
		if answers(socket) {
			return fmt.Errorf("a program still answers on %s, though no `adam run` holds %s; a second core and launcher are not started beside it, so first %s", socket, body.name, howToEnd(socket))
		}
	}
	// The command line holds the keys, so it leaves no core dump, and neither do the two programs.
	if err := syscall.Setrlimit(syscall.RLIMIT_CORE, &syscall.Rlimit{}); err != nil {
		return fmt.Errorf("turn core dumps off: %w", err)
	}

	asked, listener, err := listenForStop(body)
	if err != nil {
		return err
	}
	defer listener.Close()

	client, err := dial(body)
	if err != nil {
		return err
	}
	defer client.close()

	// The two programs learn from this pipe that the command line is gone: a read of parent ends
	// when the last writing end closes, and only the command line holds one, alive. os.Pipe has both
	// ends close when a program is started, so a program gets only what ExtraFiles names.
	parent, alive, err := os.Pipe()
	if err != nil {
		return fmt.Errorf("make the pipe the programs watch: %w", err)
	}
	defer alive.Close()
	defer parent.Close()

	s := &supervision{app: a, body: body, client: client, spec: encoded, said: map[string]bool{}}
	s.launcher = process{name: "launcher", log: body.log("launcher"), command: func() (*exec.Cmd, func(), error) {
		return launcherCommand(programs, body, parent, keys)
	}}
	s.core = process{name: "core", log: body.log("core"), command: func() (*exec.Cmd, func(), error) {
		// ExtraFiles begin at descriptor 3.
		cmd := exec.Command(programs.core, "--dir", body.path, "--parent-fd", "3")
		programs.keeping(cmd)
		cmd.ExtraFiles = []*os.File{parent}
		return logged(cmd, body, "core")
	}}

	fmt.Fprintf(a.Stderr, "%s\nIt works with what its spec gives it. `adam halt %s` stops all it does.\n", noApproval, body.name)

	conn, err := s.run(ctx, asked)
	s.core.stop(a.Timing.StopWait)
	s.launcher.stop(a.Timing.StopWait)
	if conn != nil {
		// Who asked for the stop may be gone by now.
		_, _ = io.WriteString(conn, stopped)
		_ = conn.Close()
	}
	return err
}

// holdBody keeps a second `adam run` off a body. Who only looks whether it runs holds the lock for
// a moment, so it is tried for a while.
func holdBody(body bodyFolder) (*os.File, error) {
	for end := time.Now().Add(time.Second); ; time.Sleep(10 * time.Millisecond) {
		held, err := lock(body.runLock(), syscall.LOCK_EX)
		if !errors.Is(err, errLocked) {
			return held, err
		}
		if time.Now().After(end) {
			return nil, fmt.Errorf("%s runs already; `adam stop %s` ends it", body.name, body.name)
		}
	}
}

const stopped = "stopped\n"

// listenForStop returns the connections of `adam stop`.
func listenForStop(body bodyFolder) (<-chan net.Conn, net.Listener, error) {
	if err := os.Remove(body.stopSocket()); err != nil && !errors.Is(err, fs.ErrNotExist) {
		return nil, nil, fmt.Errorf("remove an old socket: %w", err)
	}
	listener, err := net.Listen("unix", body.stopSocket())
	if err != nil {
		return nil, nil, fmt.Errorf("listen for `adam stop`: %w", err)
	}
	if err := os.Chmod(body.stopSocket(), 0o600); err != nil {
		_ = listener.Close()
		return nil, nil, fmt.Errorf("listen for `adam stop`: %w", err)
	}
	asked := make(chan net.Conn, 1)
	go func() {
		conn, err := listener.Accept()
		if err == nil {
			asked <- conn
		}
	}()
	return asked, listener, nil
}

func logged(cmd *exec.Cmd, body bodyFolder, name string) (*exec.Cmd, func(), error) {
	log, err := openLog(body.log(name))
	if err != nil {
		return nil, nil, fmt.Errorf("open the log of the %s: %w", name, err)
	}
	cmd.Stdout, cmd.Stderr = log, log
	return cmd, func() { _ = log.Close() }, nil
}

// launcherCommand hands the launcher each key as an open file and names its descriptor, so that no
// value is in an argument or in the environment.
func launcherCommand(programs programs, body bodyFolder, parent *os.File, keys map[string][]byte) (*exec.Cmd, func(), error) {
	// ExtraFiles begin at descriptor 3: the parent's pipe, then the keys.
	cmd := exec.Command(programs.launcher, "--dir", body.path, "--parent-fd", "3")
	if programs.bubblewrap != "" {
		cmd.Args = append(cmd.Args, "--bwrap", programs.bubblewrap)
	}
	programs.keeping(cmd)
	files := []*os.File{parent}
	closeFiles := func() {
		// The pipe stays open for the next start.
		for _, file := range files[1:] {
			_ = file.Close()
		}
	}
	for _, name := range slices.Sorted(maps.Keys(keys)) {
		file, err := openKey(keys[name])
		if err != nil {
			closeFiles()
			return nil, nil, err
		}
		files = append(files, file)
		cmd.Args = append(cmd.Args, "--key", fmt.Sprintf("%s=%d", name, 2+len(files)))
	}
	cmd.ExtraFiles = files
	cmd, closeLog, err := logged(cmd, body, "launcher")
	if err != nil {
		closeFiles()
		return nil, nil, err
	}
	return cmd, func() { closeFiles(); closeLog() }, nil
}

func (s *supervision) run(ctx context.Context, asked <-chan net.Conn) (net.Conn, error) {
	timing := s.app.Timing
	// A program that cannot be started at all is a broken installation, and is said at once.
	if err := s.launcher.start(time.Now()); err != nil {
		return nil, fmt.Errorf("start the launcher: %w", err)
	}
	if err := s.startCore(); err != nil {
		return nil, fmt.Errorf("start the core: %w", err)
	}

	probes := make(chan probe, 1)
	look := time.After(timing.StartProbe)
	logs := time.NewTicker(timing.LogCheck)
	defer logs.Stop()
	for {
		select {
		case <-ctx.Done():
			return nil, nil
		case conn := <-asked:
			return conn, nil
		case err := <-s.core.exited:
			s.ended(&s.core, err)
			s.core.ended(time.Now(), timing)
		case err := <-s.launcher.exited:
			s.ended(&s.launcher, err)
			s.launcher.ended(time.Now(), timing)
		case <-s.core.restart:
			if err := s.startCore(); err != nil {
				s.report("start the core: %v", err)
				s.core.ended(time.Now(), timing)
			}
		case <-s.launcher.restart:
			s.launcherSeen = false
			if err := s.launcher.start(time.Now()); err != nil {
				s.report("start the launcher: %v", err)
				s.launcher.ended(time.Now(), timing)
			}
		case <-look:
			look = nil
			go s.probe(ctx, s.starts, s.configured, probes)
		case found := <-probes:
			if found.refused != nil {
				return nil, fmt.Errorf("the core refuses the spec: %w", found.refused)
			}
			s.judge(found)
			next := timing.Probe
			if !s.configured {
				next = timing.StartProbe
			}
			look = time.After(next)
		case <-logs.C:
			for _, name := range []string{"core", "launcher"} {
				if err := trimLog(s.body.log(name), timing.LogLimit); err != nil {
					s.report("%v", err)
				}
			}
		}
	}
}

func (s *supervision) startCore() error {
	now := time.Now()
	if err := s.core.start(now); err != nil {
		return err
	}
	s.starts++
	s.answered = now
	s.launcherSeen = false
	return nil
}

// probe asks the core for its status, and gives it the spec as long as it has not taken it.
func (s *supervision) probe(ctx context.Context, core int, configured bool, out chan<- probe) {
	found := probe{core: core}
	defer func() { out <- found }()
	ctx, cancel := context.WithTimeout(ctx, s.app.Timing.Probe)
	defer cancel()
	response, err := s.client.body.GetStatus(ctx, &bodyv1alpha1.GetStatusRequest{})
	if err != nil {
		return
	}
	found.status = response.GetStatus()
	if configured {
		return
	}
	answer, err := s.client.body.Configure(ctx, &bodyv1alpha1.ConfigureRequest{Spec: s.spec})
	switch grpcstatus.Code(err) {
	case codes.OK:
		found.revision = answer.GetRevision()
	case codes.InvalidArgument, codes.FailedPrecondition, codes.PermissionDenied:
		found.refused = errors.New(grpcstatus.Convert(err).Message())
	case codes.Unavailable, codes.DeadlineExceeded:
		// No answer; judge sees to a core that gives none.
	default:
		found.failed = grpcstatus.Convert(err).Message()
	}
}

// judge ends a program that hangs. The core is judged by its own answers, the launcher by what the
// core says of it.
func (s *supervision) judge(found probe) {
	now := time.Now()
	if found.core != s.starts || !s.core.running() {
		return
	}
	if found.status == nil {
		if now.Sub(s.answered) >= s.app.Timing.Hang {
			s.report("the core gave no answer for %s; it is ended and started again", s.app.Timing.Hang)
			s.core.kill()
		}
		return
	}
	s.answered = now
	if found.failed != "" && !s.said[found.failed] {
		s.said[found.failed] = true
		s.report("the core did not take the spec, which is sent again: %s", found.failed)
	}
	if found.revision != 0 {
		s.configured = true
		s.report("%s runs with revision %d of its spec", s.body.name, found.revision)
	}
	if found.status.GetLauncherAnswers() {
		s.launcherSeen = true
		return
	}
	// A core or a launcher that has just started may not have reached the other yet.
	since := s.core.started
	if s.launcher.started.After(since) {
		since = s.launcher.started
	}
	if s.launcher.running() && (s.launcherSeen || now.Sub(since) >= 2*s.app.Timing.Hang) {
		s.report("the launcher does not answer the core; it is ended and started again")
		s.launcherSeen = false
		s.launcher.kill()
	}
}

// ended says that a program is gone, the last thing it wrote, which is mostly why, and where the rest is.
func (s *supervision) ended(p *process, err error) {
	why := exitText(err)
	if last := lastLine(p.log, p.logged); last != "" {
		why += ": " + last
	}
	s.report("the %s ended (%s); it is started again. Its output is in %s", p.name, why, p.log)
}

func (s *supervision) report(format string, args ...any) { s.app.report(format, args...) }

// report tells the person something beside the output of a command.
func (a App) report(format string, args ...any) {
	fmt.Fprintf(a.Stderr, "adam: %s\n", printable(fmt.Sprintf(format, args...)))
}

func exitText(err error) string {
	if err == nil {
		return "exit status 0"
	}
	return err.Error()
}
