package box

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"syscall"

	"golang.org/x/sys/unix"
)

// slice is the group of the user's processes in which boxes and the core share the processor by weight.
const slice = "adam.slice"

// Maker makes boxes with bubblewrap.
type Maker struct {
	bubblewrap string
	// scope is systemd-run, empty where it can make no scope for this user.
	scope  string
	busctl tool
	// names are all places of these programs.
	names []string
	// scopePolicy is what this systemd is told beside the limits.
	scopePolicy []string
	// self is this program, whose verb Verb is the supervisor.
	self  *os.File
	apart *apart
}

// supervisorPath is where a box has its supervisor. Nothing else is put at, over or below it.
const supervisorPath = "/run/adam/supervisor"

// MaxTasks is the most processes and threads of a box.
const MaxTasks = 4096

// Tools are the absolute paths of the programs that a Maker starts outside a box. One that is empty is
// looked for in the folders of the system, and never in PATH: a folder there may be one that a box writes
// in.
type Tools struct{ Bubblewrap, SystemdRun, Busctl string }

// system are the folders in which the tools are looked for.
var system = []string{"/usr/bin", "/bin", "/usr/local/bin"}

// tool is one of Tools.
type tool struct {
	// path is where it is, and err why it is nowhere.
	path string
	err  error
	// names are all the places at which it would be found.
	names []string
}

func find(name, given string) tool {
	t := tool{names: []string{given}}
	if given == "" {
		t.names = nil
		for _, folder := range system {
			t.names = append(t.names, filepath.Join(folder, name))
		}
	} else if !filepath.IsAbs(given) {
		t.err = fmt.Errorf("%s: not an absolute path of %s", given, name)
		return t
	}
	for _, path := range t.names {
		if info, err := os.Stat(path); err == nil && info.Mode().IsRegular() && info.Mode().Perm()&0o111 != 0 {
			t.path = path
			return t
		}
	}
	t.err = fmt.Errorf("no program %s in %s", name, strings.Join(t.names, ", "))
	return t
}

// NewMaker finds what this machine makes boxes with, and tries it.
func NewMaker(tools Tools, log *slog.Logger) (*Maker, error) {
	if os.Getuid() == 0 {
		return nil, errors.New("the launcher does not run as root")
	}
	bubblewrap, scope, busctl := find("bwrap", tools.Bubblewrap), find("systemd-run", tools.SystemdRun), find("busctl", tools.Busctl)
	path := bubblewrap.path
	if bubblewrap.err != nil {
		return nil, fmt.Errorf("a box on Linux needs bubblewrap: %w", bubblewrap.err)
	}
	help, err := exec.Command(path, "--help").CombinedOutput()
	if err != nil {
		return nil, fmt.Errorf("%s --help: %w", path, err)
	}
	// Without it a folder could be swapped for a link between the launcher's look and the mount.
	for _, option := range []string{"--ro-bind-fd", "--disable-userns", "--seccomp", "--size"} {
		if !bytes.Contains(help, []byte(option)) {
			return nil, fmt.Errorf("%s is too old: it does not know %s", path, option)
		}
	}
	m := &Maker{bubblewrap: path, busctl: busctl, names: slices.Concat(bubblewrap.names, scope.names, busctl.names)}
	try := exec.Command(path, append(walls(), "--ro-bind", "/", "/", "--", path, "--version")...)
	if out, err := try.CombinedOutput(); err != nil {
		return nil, fmt.Errorf("this machine lets %s make no box: %w: %s", path, err, bytes.TrimSpace(out))
	}
	if m.self, err = os.OpenFile("/proc/self/exe", unix.O_PATH, 0); err != nil {
		return nil, fmt.Errorf("open this program: %w", err)
	}
	if m.apart, err = newApart(); err != nil {
		return nil, errors.Join(err, m.self.Close())
	}
	if err := m.findScopes(scope); err != nil {
		log.Warn("no control groups: boxes have no weight and no limit on processes, and one with a memory limit does not start", "error", err)
	}
	return m, nil
}

// findScopes finds what gives a box its control group.
func (m *Maker) findScopes(run tool) error {
	if run.err != nil {
		return run.err
	}
	var err error
	// Otherwise systemd ends the whole box, the supervisor too, when the kernel ended one program in it
	// for its memory, and the end is lost. Versions before 253 do not know it for a scope.
	for _, policy := range [][]string{{"-p", "OOMPolicy=continue"}, nil} {
		m.scopePolicy = policy
		var out []byte
		if out, err = exec.Command(run.path, append(m.scopeOptions(Spec{}), m.bubblewrap, "--version")...).CombinedOutput(); err == nil {
			m.scope = run.path
			return nil
		}
		err = fmt.Errorf("%w: %s", err, bytes.TrimSpace(out))
	}
	return err
}

// Programs are the paths at which the programs are that a Maker starts outside a box, and those at which
// the next one would find them.
func (m *Maker) Programs() []string { return m.names }

// Close lets go of what the Maker holds. Boxes go on.
func (m *Maker) Close() error {
	m.apart.close()
	return m.self.Close()
}

// walls are the options that close every box.
func walls() []string {
	return []string{
		"--unshare-user", "--unshare-pid", "--unshare-net", "--unshare-ipc", "--unshare-uts", "--unshare-cgroup",
		// No program in a box makes itself root of a new namespace, which opens much of the kernel.
		"--disable-userns",
		"--cap-drop", "ALL", "--new-session", "--clearenv", "--hostname", "adam",
		"--uid", strconv.Itoa(os.Getuid()), "--gid", strconv.Itoa(os.Getgid()),
	}
}

func (m *Maker) scopeOptions(spec Spec) []string {
	weight := spec.CPUWeight
	if weight == 0 {
		weight = 100
	}
	options := []string{
		"--user", "--scope", "--quiet", "--collect", "--slice=" + slice, "-p", fmt.Sprintf("CPUWeight=%d", weight),
		"-p", fmt.Sprintf("TasksMax=%d", MaxTasks),
	}
	if spec.MaxMemory != 0 {
		options = append(options, "-p", fmt.Sprintf("MemoryMax=%d", spec.MaxMemory), "-p", "MemorySwapMax=0")
	}
	return append(append(options, m.scopePolicy...), "--")
}

// options are what bubblewrap is told of the box, with the number of each file it opens. add takes a
// file and returns that number; made does the same for one that is made here and closed after the start.
func (m *Maker) options(spec Spec, add, made func(*os.File) string) ([]string, error) {
	out := append(walls(), "--as-pid-1")
	system, err := systemMounts()
	if err != nil {
		return nil, err
	}
	out = append(out, system...)
	out = append(out, "--proc", "/proc")
	// They name the keys of the person.
	for _, name := range []string{"/proc/keys", "/proc/key-users"} {
		if _, err := os.Stat(name); err == nil {
			out = append(out, "--ro-bind", os.DevNull, name)
		}
	}
	// What is written to these two is memory. When it takes all of the box's, the kernel ends the whole
	// box and nobody is left to tell the end, so together they get less.
	tmpfs := func(path string, part uint64) {
		if spec.MaxMemory != 0 {
			out = append(out, "--size", strconv.FormatUint(max(spec.MaxMemory/part, 1), 10))
		}
		out = append(out, "--perms", "1777", "--tmpfs", path)
	}
	// The folder for shared memory is the one place in /dev a program may write in.
	out = append(out, "--dev", "/dev")
	tmpfs("/dev/shm", 4)
	out = append(out, "--remount-ro", "/dev")
	tmpfs("/tmp", 2)
	for _, mount := range spec.Mounts {
		if !filepath.IsAbs(mount.Target) || filepath.Clean(mount.Target) != mount.Target {
			return nil, fmt.Errorf("%q is not a clean absolute path in a box", mount.Target)
		}
		if mount.Target == "/" || strings.HasPrefix(supervisorPath+"/", mount.Target+"/") || strings.HasPrefix(mount.Target, supervisorPath+"/") {
			return nil, fmt.Errorf("nothing can be put at %s, where the supervisor of the box is", mount.Target)
		}
		switch {
		case mount.File != nil && mount.Writable:
			out = append(out, "--bind-fd", add(mount.File), mount.Target)
		case mount.File != nil:
			out = append(out, "--ro-bind-fd", add(mount.File), mount.Target)
		case mount.Link != "":
			out = append(out, "--symlink", mount.Link, mount.Target)
		default:
			f, err := Memory(mount.Data)
			if err != nil {
				return nil, err
			}
			out = append(out, "--perms", "0444", "--ro-bind-data", made(f), mount.Target)
		}
	}
	seccomp, err := filterFile()
	if err != nil {
		return nil, err
	}
	// The supervisor last, over whatever else is there.
	return append(out, "--ro-bind-fd", add(m.self), supervisorPath, "--seccomp", made(seccomp), "--remount-ro", "/", "--chdir", "/"), nil
}

// systemMounts are the machine's programs and libraries, and of /etc what programs need to start.
func systemMounts() ([]string, error) {
	var out []string
	for _, path := range []string{"/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32"} {
		info, err := os.Lstat(path)
		if err != nil {
			continue
		}
		if info.Mode()&os.ModeSymlink != 0 {
			target, err := os.Readlink(path)
			if err != nil {
				return nil, err
			}
			out = append(out, "--symlink", target, path)
			continue
		}
		out = append(out, "--ro-bind", path, path)
	}
	for _, name := range []string{
		"ld.so.cache", "ld.so.conf", "ld.so.conf.d", "ld.so.preload", "alternatives", "localtime", "mime.types", "protocols", "services",
		"ssl/certs", "ssl/openssl.cnf", "ssl/cert.pem", "ca-certificates", "pki/tls/certs", "pki/tls/openssl.cnf", "pki/ca-trust/extracted",
		"crypto-policies", "fonts", "terminfo", "bash_completion.d",
	} {
		path := filepath.Join("/etc", name)
		if _, err := os.Stat(path); err == nil {
			out = append(out, "--ro-bind", path, path)
		}
	}
	return out, nil
}

// Start starts the supervisor of a box and returns when it is on its way. ended is called when nothing
// of the box is left. A box that cannot be made ends without a start mark, with Notes that say why.
func (m *Maker) Start(r Record, spec Spec, changed func(), ended func()) error {
	if spec.MaxMemory != 0 && m.scope == "" {
		return ErrNoLimits
	}
	if len(spec.Command) == 0 {
		return errors.New("a box without a program")
	}
	var opened []*os.File
	defer func() {
		for _, f := range opened {
			_ = f.Close()
		}
	}()
	open := func(name string, flags int) (*os.File, error) {
		f, err := os.OpenFile(filepath.Join(r.path, name), flags, 0o600)
		if err == nil {
			opened = append(opened, f)
		}
		return f, err
	}
	// The reader comes first, so that the end of the box is seen whenever it comes.
	watched, err := os.OpenFile(filepath.Join(r.path, lifePipe), os.O_RDONLY|unix.O_NONBLOCK, 0)
	if err != nil {
		return err
	}
	fail := func(err error) error { return errors.Join(err, watched.Close()) }
	dir, err := open("", os.O_RDONLY)
	if err != nil {
		return fail(err)
	}
	life, err := open(lifePipe, os.O_WRONLY)
	if err != nil {
		return fail(err)
	}
	control, err := open(controlPipe, os.O_RDWR)
	if err != nil {
		return fail(err)
	}
	notes, err := open(notesFile, os.O_CREATE|os.O_WRONLY|os.O_APPEND)
	if err != nil {
		return fail(err)
	}
	o := order{
		Command: spec.Command, Environment: spec.Environment, Directory: spec.Directory, Inherit: len(spec.Inherit),
		Output: spec.Output != nil, MaxOutput: spec.MaxOutput, Gateway: spec.Gateway, Held: len(spec.Held), Limited: spec.MaxMemory != 0,
	}
	if spec.StartWithin != 0 {
		o.StartBy = awakeAndAsleep() + int64(spec.StartWithin)
	}
	content, err := json.Marshal(o)
	if err != nil {
		return fail(err)
	}
	orderFile, err := Memory(content)
	if err != nil {
		return fail(err)
	}
	opened = append(opened, orderFile)

	files := append([]*os.File{orderFile, dir, life, control}, spec.Inherit...)
	if spec.Output != nil {
		files = append(files, spec.Output)
	}
	files = append(files, spec.Held...)
	add := func(f *os.File) string {
		files = append(files, f)
		return strconv.Itoa(orderFD + len(files) - 1)
	}
	options, err := m.options(spec, add, func(f *os.File) string {
		opened = append(opened, f)
		return add(f)
	})
	if err != nil {
		return fail(err)
	}
	for _, option := range options {
		if strings.ContainsRune(option, 0) {
			return fail(errors.New("a name in a box has a zero byte"))
		}
	}
	// Not on the command line, which every program of this user can read.
	optionsFile, err := Memory([]byte(strings.Join(options, "\x00") + "\x00"))
	if err != nil {
		return fail(err)
	}
	opened = append(opened, optionsFile)
	argv := []string{m.bubblewrap, "--args", add(optionsFile), "--", supervisorPath, Verb}
	if m.scope != "" {
		argv = append(append([]string{m.scope}, m.scopeOptions(spec)...), argv...)
	}
	cmd := exec.Command(argv[0], argv[1:]...)
	// systemd-run finds the user's manager by the last two. The box gets none of it.
	for _, name := range []string{"PATH", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"} {
		if value, ok := os.LookupEnv(name); ok {
			cmd.Env = append(cmd.Env, name+"="+value)
		}
	}
	if cmd.Env == nil {
		cmd.Env = []string{}
	}
	cmd.Stderr = notes
	cmd.ExtraFiles = files
	// It outlives the launcher, and no signal of a terminal reaches it.
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	if err := m.apart.start(cmd); err != nil {
		return fail(fmt.Errorf("start a box: %w", err))
	}
	go func() {
		err := r.follow(watched, changed)
		// What it exits with says nothing that is not in the Record.
		_ = cmd.Wait()
		if err != nil {
			slog.Error("a box is not watched any more", "error", err)
		}
		ended()
	}()
	return nil
}

// Memory makes a file that is only in memory.
func Memory(content []byte) (*os.File, error) {
	fd, err := unix.MemfdCreate("adam", unix.MFD_CLOEXEC)
	if err != nil {
		return nil, fmt.Errorf("make a file in memory: %w", err)
	}
	f := os.NewFile(uintptr(fd), "memory")
	if _, err := f.WriteAt(content, 0); err != nil {
		return nil, errors.Join(err, f.Close())
	}
	return f, nil
}

// Kill ends a box at once with all its processes, also when its supervisor does not answer.
func (r Record) Kill() error {
	pid, err := r.Supervisor()
	if err != nil || pid == 0 {
		return err
	}
	fd, err := unix.PidfdOpen(pid, 0)
	if errors.Is(err, unix.ESRCH) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("find a box's supervisor: %w", err)
	}
	defer unix.Close(fd)
	// The number may have gone to another process before it was opened.
	if again, err := r.Supervisor(); err != nil || again != pid {
		return err
	}
	if err := unix.PidfdSendSignal(fd, unix.SIGKILL, nil, 0); err != nil && !errors.Is(err, unix.ESRCH) {
		return fmt.Errorf("end a box: %w", err)
	}
	return nil
}
