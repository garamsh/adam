//go:build unix

// Package session runs the brain that talks as a plugin: it opens the session with the core on what
// the process inherited.
package session

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"log/slog"
	mathrand "math/rand/v2"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"

	"github.com/garamsh/adam/internal/modelapi"
	"github.com/garamsh/adam/internal/voice"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// Model is the model API the program is built with.
type Model struct {
	// Provider is the name under which a spec lists its models.
	Provider string
	// New returns the API for a key, reached through a client at an address. An empty address is the
	// provider's own.
	New func(key string, client *http.Client, baseURL string) voice.API
}

// Main is all the program does: it forbids dumps, takes what it inherited and runs the brain until
// the core is lost or the process is told to end. Being told to end is no error.
func Main(version string, model Model) error {
	// Before the key is read.
	if err := modelapi.ForbidDumps(); err != nil {
		return err
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	in, err := plugin.Inherit()
	if err != nil {
		return err
	}
	if err := Run(ctx, in, version, model); err != nil && ctx.Err() == nil {
		return err
	}
	return nil
}

// usableKinds gives the packages of the kinds that this brain can use. It is not given a device of
// another.
func usableKinds() (map[string]*kind.Package, error) {
	common, err := kind.Common()
	if err != nil {
		return nil, fmt.Errorf("read the common kinds: %w", err)
	}
	usable := map[string]*kind.Package{}
	for _, name := range []string{voice.MicrophoneKind, voice.SpeakerKind} {
		if common[name] == nil {
			return nil, fmt.Errorf("this build lacks the kind %s", name)
		}
		usable[name] = common[name]
	}
	return usable, nil
}

// Run says hello to the core and runs the brain until the core is lost or ctx ends.
func Run(ctx context.Context, in *plugin.Inherited, version string, model Model) error {
	if in.Key == nil {
		return errors.New("the start gave no key for the model's API")
	}
	baseURL, err := modelapi.BaseURL(in.Info)
	if err != nil {
		return err
	}
	client, err := modelapi.NewClient(in.Info.GetEndpoints())
	if err != nil {
		return err
	}
	kinds, err := usableKinds()
	if err != nil {
		return err
	}
	// Waiting for the core's welcome does not look at ctx: the closed socket ends it.
	stop := context.AfterFunc(ctx, func() { _ = in.Main.Close() })
	core, err := plugin.Open(in.Main, in.Halt, &pluginv1.Hello{Program: "adam-brain-voice", Version: version, Role: pluginv1.Role_ROLE_BRAIN}, kinds)
	stop()
	if err != nil {
		return fmt.Errorf("open the session: %w", err)
	}
	// The process is ending: what could not be sent is lost with it.
	defer func() { _ = core.Close() }()

	service, err := voice.NewService(core, model.New(in.Key.Expose(), client, baseURL), voice.Config{
		Settings: in.Info.GetBrain(),
		Provider: model.Provider,
		RunID:    core.Welcome().GetRunId(),
		NewID:    func() string { return strings.ToLower(rand.Text()) },
		Jitter:   mathrand.Float64,
		Log:      slog.Default(),
	})
	if err != nil {
		return fmt.Errorf("start the brain: %w", err)
	}
	return service.Run(ctx)
}
