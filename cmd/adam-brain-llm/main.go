//go:build unix

// Command adam-brain-llm is the brain plugin for LLM APIs. The launcher starts it.
package main

import (
	"context"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"runtime/debug"
	"syscall"

	"github.com/garamsh/adam/internal/brain"
	"github.com/garamsh/adam/internal/brain/anthropic"
	"github.com/garamsh/adam/internal/brain/session"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

func main() {
	if err := run(); err != nil {
		slog.Error("the brain ends", "error", err)
		os.Exit(1)
	}
}

func run() error {
	// Before the key is read.
	if err := session.ForbidDumps(); err != nil {
		return err
	}
	in, err := plugin.Inherit()
	if err != nil {
		return err
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	version := ""
	if info, ok := debug.ReadBuildInfo(); ok {
		version = info.Main.Version
	}
	return session.Run(ctx, in, version, session.Model{
		Provider: anthropic.Provider,
		New: func(key string, client *http.Client) brain.Provider {
			return anthropic.NewProvider(key, client, "")
		},
	})
}
