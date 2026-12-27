// Command adam runs one body on this machine and talks to it.
package main

import (
	"context"
	"fmt"
	"os"
	"os/signal"
	"runtime/debug"
	"syscall"

	"github.com/garamsh/adam/internal/cli"
)

// version is the tag of the release. `make package` sets it.
var version = ""

func main() {
	os.Exit(run())
}

func run() int {
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM, syscall.SIGHUP)
	defer stop()

	home, err := os.UserHomeDir()
	if err != nil {
		fmt.Fprintf(os.Stderr, "adam: find the home folder: %v\n", err)
		return 1
	}
	executable, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "adam: find this program: %v\n", err)
		return 1
	}
	app := cli.App{
		Stdout:     os.Stdout,
		Stderr:     os.Stderr,
		Home:       home,
		StateHome:  os.Getenv("XDG_STATE_HOME"),
		Executable: executable,
		Bubblewrap: "/usr/bin/bwrap",
		Version:    release(),
		Timing:     cli.DefaultTiming(),
	}
	if err := app.Run(ctx, os.Args[1:]); err != nil {
		fmt.Fprintf(os.Stderr, "adam: %v\n", err)
		return 1
	}
	return 0
}

// release is what a build outside `make package` knows from Go: the commit, and the module's version for
// who installed it by one.
func release() string {
	if version != "" {
		return version
	}
	if info, ok := debug.ReadBuildInfo(); ok && info.Main.Version != "" {
		return info.Main.Version
	}
	return "of an unknown version"
}
