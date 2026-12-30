//go:build unix

// Package session runs the brain as a plugin: it opens the session with the core on what the
// process inherited, and carries the brain's messages and clock over it.
package session

import (
	"context"
	"errors"
	"fmt"
	"math/rand/v2"
	"net/http"
	"os"
	"os/signal"
	"syscall"
	"time"

	"github.com/garamsh/adam/internal/brain"
	"github.com/garamsh/adam/internal/modelapi"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// Model is the model API the program is built with.
type Model struct {
	// Provider is the name under which a spec lists its models.
	Provider string
	// New returns the adapter for a key, sending its requests through a client to an address. An
	// empty address is the provider's own.
	New func(key string, client *http.Client, baseURL string) brain.Provider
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
	for _, name := range []string{
		"adam.garam.sh/text/v1alpha1", "adam.garam.sh/command/v1alpha1",
		"adam.garam.sh/files/v1alpha1", "adam.garam.sh/tools/v1alpha1",
	} {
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
	opened, err := plugin.Open(in.Main, in.Halt, &pluginv1.Hello{Program: "adam-brain-llm", Version: version, Role: pluginv1.Role_ROLE_BRAIN}, kinds)
	stop()
	if err != nil {
		return fmt.Errorf("open the session: %w", err)
	}
	// The process is ending: what could not be sent is lost with it.
	defer func() { _ = opened.Close() }()

	core := &core{session: opened}
	service, err := brain.NewService(core, model.New(in.Key.Expose(), client, baseURL), core, brain.Config{
		Settings: in.Info.GetBrain(),
		Provider: model.Provider,
		RunID:    opened.Welcome().GetRunId(),
		Jitter:   rand.Float64,
	})
	if err != nil {
		return fmt.Errorf("start the brain: %w", err)
	}
	return service.Run(ctx)
}

// core is the session as the brain's channel and clock. The brain has no device, so no action
// reaches it.
type core struct {
	session *plugin.Session
}

// Next returns the next message, and answers a halt and a release: the brain has no device to
// bring to rest.
func (c *core) Next(ctx context.Context) (brain.Message, error) {
	for {
		event, err := c.session.Next(ctx)
		switch {
		case err != nil:
			return brain.Message{}, err
		case event.Halt != nil:
			if err := c.session.HaltDone(event.Halt.GetEpoch()); err != nil {
				return brain.Message{}, fmt.Errorf("answer a halt: %w", err)
			}
			return brain.Message{Halt: true}, nil
		case event.Release != nil:
			if err := c.session.HaltDone(event.Release.GetEpoch()); err != nil {
				return brain.Message{}, fmt.Errorf("answer a release: %w", err)
			}
		case event.Message != nil:
			return brain.Message{From: event.Message}, nil
		}
	}
}

func (c *core) Send(message *pluginv1.PluginToCore) error {
	return c.session.Send(message)
}

func (c *core) NowNs() int64 { return c.session.NowNs() }

func (c *core) After(d time.Duration) <-chan time.Time { return time.After(d) }

var _ interface {
	brain.Core
	brain.Clock
} = (*core)(nil)
