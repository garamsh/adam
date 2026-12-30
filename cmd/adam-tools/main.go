//go:build unix

// Command adam-tools is the connection to one tool server. The launcher starts it as a plugin of the
// body (docs/architecture/plugins.md); it is not run by hand.
package main

import (
	"context"
	"fmt"
	"log/slog"
	"os"
	"os/signal"
	"runtime/debug"
	"syscall"

	"github.com/garamsh/adam/internal/tools"
	"github.com/garamsh/adam/internal/tools/mcp"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

func main() {
	logger := slog.New(slog.NewTextHandler(os.Stderr, nil))
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGTERM, syscall.SIGINT)
	defer stop()
	if err := run(ctx, logger); err != nil && ctx.Err() == nil {
		logger.Error("adam-tools ended", "error", err)
		os.Exit(1)
	}
}

func run(ctx context.Context, logger *slog.Logger) error {
	inherited, err := plugin.Inherit()
	if err != nil {
		return err
	}
	settings, err := tools.ReadSettings(inherited.Info)
	if err != nil {
		return fmt.Errorf("read the settings: %w", err)
	}
	version := "unknown"
	if info, ok := debug.ReadBuildInfo(); ok {
		version = info.Main.Version
	}
	server, err := mcp.NewServer(mcp.Config{
		URL: settings.URL, Gateway: settings.Gateway,
		Header: settings.Header, Value: settings.Value, Version: version,
	}, logger)
	if err != nil {
		return err
	}
	kinds, err := kind.Common()
	if err != nil {
		return err
	}
	// Waiting for the core's welcome does not look at ctx: the closed socket ends it.
	stop := context.AfterFunc(ctx, func() { _ = inherited.Main.Close() })
	session, err := plugin.Open(inherited.Main, inherited.Halt, &pluginv1alpha1.Hello{
		Program: "adam-tools", Version: version, Role: pluginv1alpha1.Role_ROLE_CONNECTION,
	}, map[string]*kind.Package{tools.Kind: kinds[tools.Kind]})
	stop()
	if err != nil {
		return err
	}
	defer func() {
		if err := session.Close(); err != nil {
			logger.DebugContext(ctx, "close the session with the core", "error", err)
		}
	}()
	service := tools.NewService(server, tools.Options{CallTimeout: settings.CallTimeout, OnlyReads: settings.OnlyReads}, logger)
	return tools.Serve(ctx, session, tools.Unit{Name: inherited.Info.GetPlugin(), CallTimeout: settings.CallTimeout}, service, logger)
}
