//go:build unix

// Package sandbox is the connection of a PC sandbox: it registers `command`, which has the launcher open
// one box for each command, and `files`, which works on the folders of those boxes itself.
package sandbox

import (
	"context"
	"errors"

	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// ErrAway is returned when the launcher was not reached, or went away before it answered. The request may
// have had its effect.
var ErrAway = errors.New("the launcher is not reached")

// Watcher hears what the launcher says by itself. Its methods are called one after another, except that
// BoxChanged is also called while Up runs.
type Watcher interface {
	// Up is called when the launcher is reached. An error ends Boxes.Run.
	Up(ctx context.Context) error
	// Down is called when it is not reached any more.
	Down()
	// BoxChanged says that a command started or ended.
	BoxChanged(state *launcherv1alpha1.BoxState)
}

// Boxes is the launcher as this connection sees it. Requests may be made at the same time.
type Boxes interface {
	// Run reaches the launcher, again and again, until ctx ends or w returns an error.
	Run(ctx context.Context, w Watcher) error
	// Wait returns when the launcher is reached.
	Wait(ctx context.Context) error
	// Ask makes one request. It returns ErrAway when no answer came.
	Ask(ctx context.Context, request *launcherv1alpha1.SandboxToLauncher) (*launcherv1alpha1.LauncherToSandbox, error)
}
