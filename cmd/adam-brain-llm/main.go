//go:build unix

// Command adam-brain-llm is the brain plugin for LLM APIs. The launcher starts it.
package main

import (
	"log/slog"
	"net/http"
	"os"
	"runtime/debug"

	"github.com/garamsh/adam/internal/brain"
	"github.com/garamsh/adam/internal/brain/anthropic"
	"github.com/garamsh/adam/internal/brain/session"
)

func main() {
	if err := run(); err != nil {
		slog.Error("the brain ends", "error", err)
		os.Exit(1)
	}
}

func run() error {
	version := ""
	if info, ok := debug.ReadBuildInfo(); ok {
		version = info.Main.Version
	}
	return session.Main(version, session.Model{
		Provider: anthropic.Provider,
		New: func(key string, client *http.Client) brain.Provider {
			return anthropic.NewProvider(key, client, "")
		},
	})
}
