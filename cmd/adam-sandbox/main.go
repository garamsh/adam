// Command adam-sandbox is the connection of a PC sandbox. The launcher starts it as a plugin; it is not
// for a person to start.
package main

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"os"
	"os/signal"
	"syscall"

	"github.com/garamsh/adam/internal/sandbox"
	"github.com/garamsh/adam/internal/sandbox/boxsocket"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

func main() {
	if err := run(); err != nil && !errors.Is(err, context.Canceled) {
		fmt.Fprintln(os.Stderr, "adam-sandbox:", err)
		os.Exit(1)
	}
}

func run() error {
	inherited, err := plugin.Inherit()
	if err != nil {
		return err
	}
	syscall.Umask(0o022)
	var boxes string
	for _, endpoint := range inherited.Info.GetEndpoints() {
		if endpoint.GetName() == "boxes" {
			boxes = endpoint.GetPath()
		}
	}
	if boxes == "" {
		return errors.New("its spec gives it no boxes to open")
	}
	common, err := kind.Common()
	if err != nil {
		return err
	}
	kinds := map[string]*kind.Package{}
	for _, name := range []string{sandbox.CommandKind, sandbox.FilesKind} {
		if common[name] == nil {
			return fmt.Errorf("this build lacks the kind %s", name)
		}
		kinds[name] = common[name]
	}
	hello := &pluginv1alpha1.Hello{Program: "adam-sandbox", Version: "0.1.0", Role: pluginv1alpha1.Role_ROLE_CONNECTION}
	session, err := plugin.Open(inherited.Main, inherited.Halt, hello, kinds)
	if err != nil {
		return err
	}
	defer session.Close()
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGTERM, syscall.SIGINT)
	defer stop()
	log := slog.New(slog.NewTextHandler(os.Stderr, nil))
	return sandbox.NewService(inherited.Info.GetPlugin(), session, boxsocket.New(boxes, log), log).Run(ctx)
}
