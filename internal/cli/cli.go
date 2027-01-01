package cli

import (
	"bytes"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"
)

const usage = `adam runs one body on this machine and talks to it.

  adam run <spec.yaml> [--key <name>=<file>]...   run a body until it is stopped
  adam say <body> <text>...                       say something to its brain
  adam events <body> [--after <n>] [--json]       follow what happens, from where it was left
  adam status <body>                              what the body is doing
  adam halt <body> [--reason <text>]              stop all it does
  adam resume <body> <halt number>                end the halt you were shown
  adam forget <body>                              delete the conversation with its brain, for good
  adam stop <body>                                end its processes; run starts it again
  adam version                                    which release this is

run takes each key and secret the spec names from a file. --core, --launcher and --bwrap
name other programs than those that came with adam; --bwrap is the bubblewrap that makes
its boxes. forget leaves the files that the brain made, and say and forget take
--brain <name> where a body has several.
`

// Timing is how long the command line waits, and how often it looks.
type Timing struct {
	// Probe is the time between two status requests to a running core.
	Probe time.Duration
	// Hang is the time without an answer after which the core is ended.
	Hang time.Duration
	// StartProbe is the time between two requests to a core that has not answered yet.
	StartProbe time.Duration
	// MinDelay and MaxDelay bound the wait before a process that ended is started again.
	MinDelay, MaxDelay time.Duration
	// Steady is how long a process has to run for the wait to begin at MinDelay again.
	Steady time.Duration
	// StopWait is how long a process has to end after SIGTERM.
	StopWait time.Duration
	// LogCheck is the time between two looks at the size of the logs.
	LogCheck time.Duration
	// LogLimit is the size a log may have before it is moved aside.
	LogLimit int64
	// CallWait is how long a call is sent again to a core that does not answer.
	CallWait time.Duration
}

// DefaultTiming is the timing of the design (docs/architecture/failure.md, plugins.md).
func DefaultTiming() Timing {
	return Timing{
		Probe:      5 * time.Second,
		Hang:       15 * time.Second,
		StartProbe: 100 * time.Millisecond,
		MinDelay:   100 * time.Millisecond,
		MaxDelay:   5 * time.Second,
		Steady:     30 * time.Second,
		StopWait:   30 * time.Second,
		LogCheck:   5 * time.Second,
		LogLimit:   16 << 20,
		CallWait:   30 * time.Second,
	}
}

// App is the command line with what it takes from the machine.
type App struct {
	Stdout, Stderr io.Writer
	// Home is the person's home folder.
	Home string
	// StateHome is XDG_STATE_HOME. Empty or relative: ~/.local/state.
	StateHome string
	// Executable is the path of the command line. The programs that came with it are in
	// ../libexec/adam/ beside its folder.
	Executable string
	// Bubblewrap is the path of the system's bubblewrap.
	Bubblewrap string
	// Version is the release, as its tag names it.
	Version string
	Timing  Timing
}

// errUsage is returned when the arguments do not make a command.
var errUsage = errors.New("wrong arguments; `adam help` shows the commands")

// Run runs one command. Its error is fit to be shown on a terminal.
func (a App) Run(ctx context.Context, args []string) error {
	if err := a.run(ctx, args); err != nil {
		return shown{err}
	}
	return nil
}

// shown is an error whose sentence may hold words of the core, a model or a plugin.
type shown struct{ err error }

func (s shown) Error() string { return printable(s.err.Error()) }
func (s shown) Unwrap() error { return s.err }

func (a App) run(ctx context.Context, args []string) error {
	if len(args) == 0 {
		fmt.Fprint(a.Stderr, usage)
		return errUsage
	}
	command, args := args[0], args[1:]
	switch command {
	case "help", "-h", "--help":
		fmt.Fprint(a.Stdout, usage)
		return nil
	case "version", "--version":
		if len(args) > 0 {
			return errUsage
		}
		fmt.Fprintf(a.Stdout, "adam %s\n", a.Version)
		return nil
	case "run":
		return a.runBody(ctx, args)
	case "say":
		return a.say(ctx, args)
	case "events":
		return a.events(ctx, args)
	case "status":
		return a.status(ctx, args)
	case "halt":
		return a.halt(ctx, args)
	case "resume":
		return a.resume(ctx, args)
	case "forget":
		return a.forget(ctx, args)
	case "stop":
		return a.stop(ctx, args)
	}
	return fmt.Errorf("no command %q: %w", command, errUsage)
}

func (a App) libexec() string {
	return filepath.Join(filepath.Dir(a.Executable), "..", "libexec", "adam")
}

// parse reads flags that may stand before, between or after the other arguments, and returns the
// others. Everything after `--` is one of the others.
func (a App) parse(set *flag.FlagSet, args []string) ([]string, error) {
	set.SetOutput(a.Stderr)
	var rest []string
	for {
		if err := set.Parse(args); err != nil {
			return nil, err
		}
		left := set.Args()
		parsed := len(args) - len(left)
		if len(left) == 0 {
			return rest, nil
		}
		if parsed > 0 && args[parsed-1] == "--" {
			return append(rest, left...), nil
		}
		rest, args = append(rest, left[0]), left[1:]
	}
}

// keyFlags collects `--key <name>=<file>`. It takes every text and leaves the looking to readKeys:
// package flag writes a refused one into its error, and it may be the key itself.
type keyFlags []string

func (k *keyFlags) String() string { return "" }

func (k *keyFlags) Set(value string) error {
	*k = append(*k, value)
	return nil
}

func (a App) runBody(ctx context.Context, args []string) error {
	set := flag.NewFlagSet("run", flag.ContinueOnError)
	var keys keyFlags
	set.Var(&keys, "key", "a key or secret the spec names, as <name>=<file>")
	core := set.String("core", filepath.Join(a.libexec(), "adam-core"), "the core's program")
	launcher := set.String("launcher", filepath.Join(a.libexec(), "adam-launcher"), "the launcher's program")
	bubblewrap := set.String("bwrap", "", "the bubblewrap that makes the boxes; empty: the one that came with adam, else the system's")
	keptFor := set.Int64("keep-for", 0, "for how many `seconds` what is kept of a finished command and of a call stays; 0: 7 days")
	rest, err := a.parse(set, args)
	if err != nil {
		return err
	}
	if len(rest) != 1 || *keptFor < 0 {
		return errUsage
	}
	spec, err := readSpec(rest[0], machine{home: a.Home, libexec: a.libexec()})
	if err != nil {
		return fmt.Errorf("read the spec %s: %w", rest[0], err)
	}
	values, err := readKeys(spec, keys)
	if err != nil {
		return err
	}
	body, err := a.folder(spec.GetName())
	if err != nil {
		return err
	}
	if err := checkPlaces(spec, filepath.Dir(body.path)); err != nil {
		return err
	}
	// A bare name would be looked for here by one call and in PATH by the other.
	for _, program := range []*string{core, launcher} {
		if *program, err = filepath.Abs(*program); err != nil {
			return fmt.Errorf("find the program %s: %w", *program, err)
		}
	}
	if *bubblewrap, err = a.bubblewrap(*bubblewrap); err != nil {
		return err
	}
	return a.supervise(ctx, body, spec, values, programs{core: *core, launcher: *launcher, bubblewrap: *bubblewrap, keptFor: *keptFor})
}

// bubblewrap returns the absolute path of the bubblewrap that the launcher is told of, and nothing where
// it looks for the system's itself. A package has its own copy only where AppArmor asks for one.
func (a App) bubblewrap(given string) (string, error) {
	own := filepath.Join(a.libexec(), "bwrap")
	if given == "" {
		if _, err := os.Stat(own); errors.Is(err, fs.ErrNotExist) {
			return "", nil
		}
		given = own
		// It is a copy that the package makes again after each update, unless an update stopped midway.
		if same, err := sameContent(own, a.Bubblewrap); err != nil || !same {
			fmt.Fprintf(a.Stderr, "Warning: %s is not the same as %s, so the boxes may lack a security update. `sudo dpkg --configure -a` or installing adam again makes it the same.\n", own, a.Bubblewrap)
		}
	}
	path, err := filepath.Abs(given)
	if err != nil {
		return "", fmt.Errorf("find the program %s: %w", given, err)
	}
	return path, nil
}

func sameContent(one, other string) (bool, error) {
	a, err := os.ReadFile(one)
	if err != nil {
		return false, err
	}
	b, err := os.ReadFile(other)
	return bytes.Equal(a, b), err
}

func (a App) say(ctx context.Context, args []string) error {
	set := flag.NewFlagSet("say", flag.ContinueOnError)
	brain := set.String("brain", "", "the brain, where the body has several")
	rest, err := a.parse(set, args)
	if err != nil {
		return err
	}
	if len(rest) < 2 {
		return errUsage
	}
	return a.withCore(rest[0], func(c *client) error {
		input, err := c.say(ctx, *brain, strings.Join(rest[1:], " "))
		if err != nil {
			return err
		}
		fmt.Fprintf(a.Stdout, "taken as input %d\n", input)
		return nil
	})
}

func (a App) forget(ctx context.Context, args []string) error {
	set := flag.NewFlagSet("forget", flag.ContinueOnError)
	brain := set.String("brain", "", "the brain, where the body has several")
	rest, err := a.parse(set, args)
	if err != nil {
		return err
	}
	if len(rest) != 1 {
		return errUsage
	}
	return a.withCore(rest[0], func(c *client) error {
		left, err := c.forget(ctx, *brain)
		if err != nil {
			return err
		}
		fmt.Fprintf(a.Stdout, "%s has forgotten the conversation\n", rest[0])
		for _, unit := range left {
			fmt.Fprintf(a.Stdout, "%s still keeps what its commands printed, and deletes it once it answers\n", printable(unit))
		}
		return nil
	})
}

func (a App) status(ctx context.Context, args []string) error {
	rest, err := a.parse(flag.NewFlagSet("status", flag.ContinueOnError), args)
	if err != nil {
		return err
	}
	if len(rest) != 1 {
		return errUsage
	}
	return a.withCore(rest[0], func(c *client) error {
		status, err := c.status(ctx)
		if err != nil {
			return err
		}
		writeStatus(a.Stdout, rest[0], status)
		return nil
	})
}

func (a App) halt(ctx context.Context, args []string) error {
	set := flag.NewFlagSet("halt", flag.ContinueOnError)
	reason := set.String("reason", "", "one plain sentence")
	rest, err := a.parse(set, args)
	if err != nil {
		return err
	}
	if len(rest) != 1 {
		return errUsage
	}
	return a.withCore(rest[0], func(c *client) error {
		number, err := c.halt(ctx, *reason)
		if err != nil {
			return err
		}
		fmt.Fprintf(a.Stdout, "%s is halted by halt %d; `adam resume %s %d` ends it\n",
			rest[0], number, rest[0], number)
		return nil
	})
}

func (a App) resume(ctx context.Context, args []string) error {
	rest, err := a.parse(flag.NewFlagSet("resume", flag.ContinueOnError), args)
	if err != nil {
		return err
	}
	if len(rest) != 2 {
		return fmt.Errorf("name the halt, as `adam status` shows it: %w", errUsage)
	}
	number, err := strconv.ParseUint(rest[1], 10, 64)
	if err != nil || number == 0 {
		return fmt.Errorf("%q is not the number of a halt", rest[1])
	}
	return a.withCore(rest[0], func(c *client) error {
		return c.resume(ctx, a.Stdout, rest[0], number)
	})
}
