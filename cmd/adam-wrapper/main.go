// Command adam-wrapper is the first process of a plugin container in a cluster. The launcher of the Pod
// has it start and end the plugin.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"log/slog"
	"os"
	"os/signal"
	"strings"
	"syscall"

	"github.com/garamsh/adam/internal/wrapper"
)

func main() {
	if len(os.Args) == 2 && os.Args[1] == wrapper.Verb {
		os.Exit(wrapper.Enter())
	}
	if err := run(os.Args[1:]); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			os.Exit(2)
		}
		fmt.Fprintln(os.Stderr, "adam-wrapper:", err)
		os.Exit(1)
	}
}

func run(args []string) error {
	config := wrapper.Config{Keys: map[string]string{}, Log: slog.New(slog.NewTextHandler(os.Stderr, nil))}
	flags := flag.NewFlagSet("adam-wrapper", flag.ContinueOnError)
	flags.StringVar(&config.Plugin, "plugin", "", "`name` of the plugin of this container")
	flags.StringVar(&config.Socket, "socket", "", "`path` of the launcher's socket for this container")
	flags.StringVar(&config.Gateway, "gateway", "", "`path` of the gateway's socket, where the plugin's box names hosts")
	flags.StringVar(&config.CA, "ca", "", "`path` of the file with the gateway's CA, where the box has a secret")
	flags.Func("key", "`name=path` of the file with a brain's key", func(value string) error {
		name, path, ok := strings.Cut(value, "=")
		if !ok || name == "" {
			return errors.New("not in the form name=path")
		}
		if _, ok := config.Keys[name]; ok {
			return fmt.Errorf("%s is there twice", name)
		}
		config.Keys[name] = path
		return nil
	})
	if err := flags.Parse(args); err != nil {
		return err
	}
	if config.Plugin == "" || config.Socket == "" || flags.NArg() > 0 {
		return errors.New("it takes flags alone, and --plugin and --socket have to be there")
	}
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()
	return wrapper.Run(ctx, config)
}
