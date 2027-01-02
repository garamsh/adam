// Command adam-launcher starts the plugins of one body and the boxes of its commands. It is a person's
// way in on a PC, and the program that is started first.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"log/slog"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/garamsh/adam/internal/launcher"
	"github.com/garamsh/adam/internal/launcher/box"
	"github.com/garamsh/adam/internal/launcher/cluster"
	"github.com/garamsh/adam/internal/launcher/sluice"
	"github.com/garamsh/adam/internal/launcher/socket"
)

const (
	// coreWeight is the core's share of the processor against 100 of a box whose spec says nothing.
	coreWeight = 1000
	// maxSecret is the most bytes of a value that comes by --key.
	maxSecret = 64 << 10
	// stopWithin is how long the launcher of a Pod waits for the core to end the plugins.
	stopWithin = 15 * time.Second
)

func main() {
	if len(os.Args) == 2 && os.Args[1] == box.Verb {
		os.Exit(box.Supervise())
	}
	if err := run(os.Args[1:]); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			os.Exit(2)
		}
		fmt.Fprintln(os.Stderr, "adam-launcher:", err)
		os.Exit(1)
	}
}

func run(args []string) (err error) {
	came, err := inherited()
	if err != nil {
		return err
	}
	// First, since the descriptors of the keys are open from the start.
	if err := keepToItself(); err != nil {
		return err
	}
	secrets := keys{}
	flags := flag.NewFlagSet("adam-launcher", flag.ContinueOnError)
	folder := flags.String("dir", "", "the body's `folder`")
	parent := flags.Int("parent-fd", -1, "`descriptor` of the reading end of a pipe; the launcher ends when the writing end is closed")
	named := map[int]bool{}
	maxBoxes := flags.Int("max-boxes", launcher.DefaultMaxBoxes, "how many commands (`count`) run at the same time")
	maxOutput := flags.Int64("max-output", launcher.DefaultMaxOutput, "from how many `bytes` of output of commands that are not forgotten on no new one starts")
	keptFor := flags.Int64("keep-for", int64(launcher.DefaultKeptFor/time.Second), "for how many `seconds` the name and the output of a forgotten command are kept")
	wrappers := flags.String("wrappers", "", "`folder` that has one for each plugin container; the launcher then starts plugins through the wrappers of a Pod, and no box")
	var tools box.Tools
	flags.StringVar(&tools.Bubblewrap, "bwrap", "", "`path` of bubblewrap, where it is in no folder of the system")
	flags.StringVar(&tools.SystemdRun, "systemd-run", "", "`path` of systemd-run, as --bwrap")
	flags.StringVar(&tools.Busctl, "busctl", "", "`path` of busctl, as --bwrap")
	flags.Func("key", "`name=descriptor` of a brain's key or of a secret, an open file that is read once", func(value string) error {
		number, err := secrets.read(value)
		named[number] = true
		return err
	})
	if err := flags.Parse(args); err != nil {
		return err
	}
	if *folder == "" || flags.NArg() > 0 {
		return errors.New("it takes --dir and other flags alone, and --dir has to be there")
	}
	if *maxBoxes < 1 || *maxOutput < 1 || *keptFor < 1 {
		return errors.New("--max-boxes, --max-output and --keep-for are 1 or more")
	}
	named[*parent] = true
	closeUnnamed(came, named)
	body, err := filepath.Abs(*folder)
	if err != nil {
		return err
	}

	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM, syscall.SIGHUP)
	defer stop()
	commandLine := 0
	if *parent != -1 {
		commandLine = os.Getppid()
		if err := watch(*parent, stop); err != nil {
			return err
		}
	}
	log := slog.New(slog.NewTextHandler(os.Stderr, nil))
	if *wrappers != "" {
		if len(secrets) > 0 {
			return errors.New("with --wrappers the keys go to the wrappers, and not to the launcher")
		}
		return serveCluster(ctx, *wrappers, filepath.Join(body, "launcher.sock"), log)
	}
	maker, err := box.NewMaker(tools, log)
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, maker.Close()) }()
	gateway, closeGateway, err := findGateway(body, log)
	if err != nil {
		return err
	}
	defer closeGateway()
	service, err := launcher.NewService(ctx, launcher.Config{
		Gateway: gateway, Folder: body, Secrets: secrets, Maker: maker, Parent: commandLine, MaxBoxes: *maxBoxes, MaxOutput: *maxOutput,
		KeptFor: time.Duration(*keptFor) * time.Second, Log: log,
	})
	if err != nil {
		return err
	}
	// What runs goes on, and the next launcher takes it up.
	defer func() { err = errors.Join(err, service.Close()) }()
	met := func(pid int) {
		if err := maker.Weigh(pid, "adam-core", coreWeight); err != nil {
			log.Warn("the core has no weight against the boxes", "error", err)
		}
	}
	server, err := socket.Listen(service, filepath.Join(body, "launcher.sock"), launcher.BoxesSocketPath(body), met, log)
	if err != nil {
		return err
	}
	return server.Serve(ctx)
}

// serveCluster is the launcher of a Pod.
func serveCluster(ctx context.Context, wrappers, path string, log *slog.Logger) (err error) {
	service, err := cluster.NewService(ctx, wrappers, log)
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, service.Close()) }()
	server, err := socket.Listen(service, path, "", nil, log)
	if err != nil {
		return err
	}
	// All containers of a Pod are told to stop at once, and the core ends its plugins through this one.
	serving, stop := context.WithCancel(context.WithoutCancel(ctx))
	defer stop()
	context.AfterFunc(ctx, func() {
		service.Idle(stopWithin)
		stop()
	})
	return server.Serve(serving)
}

// findGateway returns the body's sluice when it came with this program, nil when it did not.
func findGateway(body string, log *slog.Logger) (_ launcher.Gateway, end func(), err error) {
	self, err := os.Executable()
	if err != nil {
		return nil, nil, err
	}
	program, err := sluice.Find(self)
	if errors.Is(err, fs.ErrNotExist) {
		log.Warn("no sluice lies beside this program, so no box that names a host starts")
		return nil, func() {}, nil
	}
	if err != nil {
		return nil, nil, err
	}
	gateway, err := sluice.New(sluice.Config{Program: program, Folder: filepath.Join(body, "sluice"), Log: log})
	if err != nil {
		return nil, nil, err
	}
	return gateway, gateway.Close, nil
}

// watch calls gone when the other end of the pipe on a descriptor is closed.
func watch(descriptor int, gone func()) error {
	var info syscall.Stat_t
	if descriptor < 3 {
		return errors.New("--parent-fd is not a descriptor from 3 on")
	}
	if err := syscall.Fstat(descriptor, &info); err != nil {
		return fmt.Errorf("--parent-fd: %w", err)
	}
	if info.Mode&syscall.S_IFMT != syscall.S_IFIFO {
		return errors.New("--parent-fd is not a pipe")
	}
	pipe := os.NewFile(uintptr(descriptor), "parent")
	go func() {
		defer pipe.Close()
		// A parent that cannot be watched any more counts as gone too.
		_, _ = io.Copy(io.Discard, pipe)
		gone()
	}()
	return nil
}

// keys are the values that came by --key.
type keys map[string][]byte

// read reads one and closes its file, so that nothing the launcher starts can. It returns the number
// of the file, which may be that of another by then.
func (k keys) read(value string) (int, error) {
	name, number, ok := strings.Cut(value, "=")
	fd, err := strconv.ParseUint(number, 10, 16)
	if !ok || name == "" || err != nil || fd < 3 {
		return -1, errors.New("not in the form name=descriptor, with a descriptor from 3 on")
	}
	if _, ok := k[name]; ok {
		return -1, fmt.Errorf("%s is there twice", name)
	}
	f := os.NewFile(uintptr(fd), name)
	b, err := io.ReadAll(io.LimitReader(f, maxSecret+1))
	if err := errors.Join(err, f.Close()); err != nil {
		return int(fd), err
	}
	// A file that an editor or a shell wrote ends with a newline, which is no part of the value.
	b = []byte(strings.TrimSuffix(strings.TrimSuffix(string(b), "\n"), "\r"))
	if len(b) == 0 || len(b) > maxSecret {
		return int(fd), fmt.Errorf("the value of %s has %d bytes, not 1 to %d", name, len(b), maxSecret)
	}
	k[name] = b
	return int(fd), nil
}
