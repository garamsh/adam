//go:build unix

// Command adam-brain-voice is the brain plugin for APIs of models that hear and speak. The launcher starts
// it.
package main

import (
	"log/slog"
	"os"
	"runtime/debug"

	"github.com/garamsh/adam/internal/voice/openai"
	"github.com/garamsh/adam/internal/voice/session"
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
		Provider: openai.Provider,
		New:      openai.NewAPI,
	})
}
