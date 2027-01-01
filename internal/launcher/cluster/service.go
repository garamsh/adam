package cluster

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"log/slog"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/garamsh/adam/internal/launcher"
	"github.com/garamsh/adam/internal/launcher/socket"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// SocketName is the name of the launcher's socket in the folder of each plugin container.
const SocketName = "launcher.sock"

// TokenName is the name of the file beside the socket with what the wrapper has to say. Another is
// written at each start of the launcher, before it listens.
const TokenName = "token"

const (
	// metWithin is how long a new launcher waits for the wrappers, which tell it what runs.
	metWithin = 5 * time.Second
	// awayFor is how long a wrapper may be away before what it ran counts as lost.
	awayFor = 10 * time.Second
	// startWithin is how long a wrapper may take to start its plugin.
	startWithin = 20 * time.Second
	// lateEnd is how long after the grace of an end the wrapper may take to tell it.
	lateEnd = 5 * time.Second
)

// errComputer is the answer to all that is about boxes of commands.
var errComputer = errors.New("a cluster has no boxes of commands: a computer runs them")

// Service is the launcher of a Pod.
type Service struct {
	log        *slog.Logger
	containers map[string]*container
	stopped    sync.WaitGroup

	eventsMu sync.Mutex
	events   launcher.Events
	untold   []*launcherv1alpha1.PluginEnded
}

var _ launcher.Service = (*Service)(nil)

// NewService listens for the wrapper of each plugin container. Each has a folder in wrappers with the
// plugin's name, which no other container but the launcher's has.
func NewService(ctx context.Context, wrappers string, log *slog.Logger) (*Service, error) {
	folders, err := os.ReadDir(wrappers)
	if err != nil {
		return nil, fmt.Errorf("the folder of the wrappers: %w", err)
	}
	s := &Service{log: log, containers: map[string]*container{}}
	for _, folder := range folders {
		name := folder.Name()
		if !folder.IsDir() || !launcher.IsPluginName(name) {
			return nil, errors.Join(fmt.Errorf("%s is not the folder of a plugin", filepath.Join(wrappers, name)), s.Close())
		}
		token := rand.Text()
		tokenPath, socketPath := filepath.Join(wrappers, name, TokenName), filepath.Join(wrappers, name, SocketName)
		if err := errors.Join(os.WriteFile(tokenPath, []byte(token), 0o600), os.Chmod(tokenPath, 0o640)); err != nil {
			return nil, errors.Join(err, s.Close())
		}
		listener, err := socket.ListenAt(socketPath)
		if err != nil {
			return nil, errors.Join(err, s.Close())
		}
		// The wrapper runs as another user of the Pod's group.
		if err := os.Chmod(socketPath, 0o660); err != nil {
			return nil, errors.Join(err, listener.Close(), s.Close())
		}
		c := &container{name: name, token: token, log: log.With("plugin", name), listener: listener, tell: s.tellPluginEnded, changed: make(chan struct{})}
		s.containers[name] = c
		s.stopped.Go(c.accept)
	}
	if len(s.containers) == 0 {
		return nil, fmt.Errorf("%s has no folder of a plugin", wrappers)
	}
	met := time.NewTimer(metWithin)
	defer met.Stop()
	for name, c := range s.containers {
		if _, err := c.await(ctx, met.C); err != nil {
			log.Warn("the wrapper of a plugin did not come yet", "plugin", name)
			break
		}
	}
	return s, nil
}

// Tell has events told to e from now on.
func (s *Service) Tell(e launcher.Events) {
	s.eventsMu.Lock()
	defer s.eventsMu.Unlock()
	s.events = e
	if e == nil {
		return
	}
	for _, ended := range s.untold {
		e.PluginEnded(ended)
	}
	s.untold = nil
}

func (s *Service) tellPluginEnded(ended *launcherv1alpha1.PluginEnded) {
	s.eventsMu.Lock()
	defer s.eventsMu.Unlock()
	if s.events == nil {
		s.untold = append(s.untold, ended)
		return
	}
	s.events.PluginEnded(ended)
}

// StartPlugin has the wrapper of the plugin's container start it.
func (s *Service) StartPlugin(ctx context.Context, start *launcherv1alpha1.StartPlugin, sockets []*os.File) error {
	c := s.containers[start.GetPlugin()]
	switch {
	case c == nil:
		return fmt.Errorf("this Pod has no container for a plugin %q", start.GetPlugin())
	case start.GetInstance() == "":
		return errors.New("the start has no name")
	case start.GetCommandBox() != nil:
		return errComputer
	}
	return c.start(ctx, start, sockets)
}

// EndPlugin has the wrapper end its plugin.
func (s *Service) EndPlugin(end *launcherv1alpha1.EndPlugin) *launcherv1alpha1.PluginEnded {
	c := s.containers[end.GetPlugin()]
	if c == nil {
		return lost(end.GetPlugin(), end.GetInstance())
	}
	return c.end(end)
}

// Plugins returns what runs.
func (s *Service) Plugins() []*launcherv1alpha1.RunningPlugin {
	var out []*launcherv1alpha1.RunningPlugin
	for name, c := range s.containers {
		if instance := c.runs(); instance != "" {
			out = append(out, &launcherv1alpha1.RunningPlugin{Plugin: name, Instance: instance})
		}
	}
	slices.SortFunc(out, func(a, b *launcherv1alpha1.RunningPlugin) int { return strings.Compare(a.GetPlugin(), b.GetPlugin()) })
	return out
}

// CoreRuns has nothing to look at: no plugin container has a file of the core's.
func (s *Service) CoreRuns(int) error { return nil }

// CheckUnit refuses a unit that acts on the node.
func (s *Service) CheckUnit(reach pluginv1alpha1.Reach) (*os.File, error) {
	switch reach {
	case pluginv1alpha1.Reach_REACH_IN_BOX, pluginv1alpha1.Reach_REACH_ELSEWHERE:
		return nil, nil
	case pluginv1alpha1.Reach_REACH_THIS_MACHINE:
		return nil, errors.New("a unit that acts outside every box has no place on the node of a cluster")
	case pluginv1alpha1.Reach_REACH_UNSPECIFIED:
	}
	// Also a reach that a later release added.
	return nil, errors.New("it is not said where the unit acts")
}

// Unit fails, as all below do: a cluster has no boxes of commands.
func (s *Service) Unit() (*launcherv1alpha1.Unit, error) { return nil, errComputer }

// OpenBox fails.
func (s *Service) OpenBox(*launcherv1alpha1.OpenBox) (string, error) { return "", errComputer }

// LookAtBox fails.
func (s *Service) LookAtBox(*launcherv1alpha1.BoxName) (*launcherv1alpha1.BoxState, error) {
	return nil, errComputer
}

// SignalBox fails.
func (s *Service) SignalBox(*launcherv1alpha1.SignalBox) (*launcherv1alpha1.BoxState, error) {
	return nil, errComputer
}

// ForgetBox fails.
func (s *Service) ForgetBox(string) error { return errComputer }

// EraseBoxes fails.
func (s *Service) EraseBoxes(string) error { return errComputer }

// Boxes fails.
func (s *Service) Boxes() ([]*launcherv1alpha1.BoxState, error) { return nil, errComputer }

// Idle returns when no plugin runs, or after patience.
func (s *Service) Idle(patience time.Duration) {
	for until := time.Now().Add(patience); len(s.Plugins()) > 0 && time.Now().Before(until); {
		time.Sleep(50 * time.Millisecond)
	}
}

// Close lets go of the wrappers. What runs goes on.
func (s *Service) Close() error {
	var err error
	for _, c := range s.containers {
		err = errors.Join(err, c.close())
	}
	s.stopped.Wait()
	return err
}
