//go:build unix

package sandbox

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"runtime"
	"sync"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/sandbox/files"
	commandv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	filesv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

const (
	// CommandKind and FilesKind are the kinds this connection registers.
	CommandKind = "adam.garam.sh/command/v1alpha1"
	FilesKind   = "adam.garam.sh/files/v1alpha1"

	shell = "/bin/sh"
	user  = "agent"
	// maxOutput is the most bytes kept of one command's output.
	maxOutput = 64 << 20
)

// Core is the core as this connection sees it, a plugin.Session.
type Core interface {
	Next(ctx context.Context) (*plugin.Event, error)
	Send(message *pluginv1alpha1.PluginToCore) error
	Register(unit *pluginv1alpha1.RegisterUnit) error
	HaltDone(epoch uint64, unconfirmed ...*corev1alpha1.UnconfirmedStop) error
	Kind(name string) *corev1alpha1.KindVersion
	NowNs() int64
}

// Service is the connection.
type Service interface {
	// Run serves the core until it or the launcher ends the work. What runs in boxes goes on.
	Run(ctx context.Context) error
}

type service struct {
	unit  string
	core  Core
	boxes Boxes
	log   *slog.Logger

	// ctx ends with Run, and fail ends it with a cause.
	ctx  context.Context
	fail context.CancelCauseFunc

	mu sync.Mutex
	// told is what the launcher said that this is the connection of. files is made from it.
	told  *launcherv1alpha1.Unit
	files *files.Files
	// registered says that the core has the unit.
	registered bool
	commands   map[sending]*command
	// opened is closed when the last command that came was given to the launcher, so that commands are
	// opened in the order they came. changed is the same for actions that change files.
	opened, changed chan struct{}
	waiting         map[*change]struct{}
	// doing is what has begun and not ended, beside the commands.
	doing map[sending]struct{}
}

// NewService returns the connection for a unit.
func NewService(unit string, core Core, boxes Boxes, log *slog.Logger) Service {
	done := make(chan struct{})
	close(done)
	return &service{
		unit: unit, core: core, boxes: boxes, log: log, opened: done, changed: done,
		commands: map[sending]*command{}, waiting: map[*change]struct{}{}, doing: map[sending]struct{}{},
	}
}

func (s *service) Run(ctx context.Context) error {
	s.ctx, s.fail = context.WithCancelCause(ctx)
	defer s.fail(nil)
	ended := make(chan struct{})
	go func() {
		defer close(ended)
		if err := s.boxes.Run(s.ctx, s); err != nil {
			s.fail(err)
		}
	}()
	defer func() { <-ended }()
	// The waiting above is for what this ends.
	defer s.fail(nil)
	for {
		event, err := s.core.Next(s.ctx)
		if err != nil {
			if cause := context.Cause(s.ctx); cause != nil {
				return cause
			}
			return err
		}
		if err := s.take(event); err != nil {
			return err
		}
	}
}

// send sends to the core. Without a core there is nothing to do any more.
func (s *service) send(message *pluginv1alpha1.PluginToCore) {
	if err := s.core.Send(message); err != nil {
		s.fail(err)
	}
}

func (s *service) take(event *plugin.Event) error {
	switch {
	case event.Halt != nil:
		s.halt(event.Halt.GetEpoch())
	case event.Release != nil:
		s.release(event.Release.GetEpoch())
	case event.Action != nil:
		s.act(event.Action)
	default:
		return s.hear(event.Message)
	}
	return nil
}

func (s *service) hear(message *pluginv1alpha1.CoreToPlugin) error {
	switch m := message.GetMessage().(type) {
	case *pluginv1alpha1.CoreToPlugin_UnitRefused:
		return fmt.Errorf("the core refused the unit: %s", m.UnitRefused.GetReason())
	case *pluginv1alpha1.CoreToPlugin_UnitTakenOut:
		s.takenOut()
	case *pluginv1alpha1.CoreToPlugin_AskOpen:
		for _, open := range m.AskOpen.GetSendings() {
			go s.answer(open)
		}
	case *pluginv1alpha1.CoreToPlugin_CancelSending:
		s.cancel(m.CancelSending)
	case *pluginv1alpha1.CoreToPlugin_FollowOutput:
		go s.follow(m.FollowOutput)
	case *pluginv1alpha1.CoreToPlugin_ForgetActions:
		go s.forget(m.ForgetActions)
	case *pluginv1alpha1.CoreToPlugin_EraseActions:
		go s.erase(m.EraseActions)
	}
	return nil
}

func (s *service) act(action *receive.Action) {
	switch action.Type {
	case "start":
		s.start(action)
	case "signal":
		go s.signal(action)
	default:
		s.file(action)
	}
}

// Up is called by the launcher's side when the launcher is reached.
func (s *service) Up(ctx context.Context) error {
	answer, err := s.boxes.Ask(ctx, &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_GetUnit{GetUnit: &launcherv1alpha1.GetUnit{}}})
	if err != nil {
		return err
	}
	unit := answer.GetUnit()
	if err := check(unit); err != nil {
		return err
	}
	s.mu.Lock()
	first := s.told == nil
	if !first && !proto.Equal(s.told, unit) {
		s.mu.Unlock()
		return errors.New("the launcher has another unit now, which takes a new start of this connection")
	}
	if first {
		s.told, s.files = unit, files.New(unit)
	}
	registered := s.registered
	s.registered = true
	s.mu.Unlock()
	if !registered {
		return s.register()
	}
	s.reach(true)
	// The states come to BoxChanged, with all that was missed.
	return s.list(ctx)
}

func check(unit *launcherv1alpha1.Unit) error {
	if len(unit.GetIdentity().GetMark()) < 16 {
		return errors.New("the launcher broke the contract: a unit without a mark")
	}
	for _, folder := range unit.GetFolders() {
		if folder.GetTarget() == unit.GetFolder() && unit.GetFolder() != "" {
			return nil
		}
	}
	return fmt.Errorf("the launcher broke the contract: %q is not among the folders of the unit", unit.GetFolder())
}

// Down is called when the launcher is not reached any more.
func (s *service) Down() { s.reach(false) }

func (s *service) reach(reachable bool) {
	s.mu.Lock()
	registered := s.registered
	s.mu.Unlock()
	if registered {
		s.send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_UnitReach{UnitReach: &pluginv1alpha1.UnitReach{Unit: s.unit, Reachable: reachable}}})
	}
}

func (s *service) list(ctx context.Context) error {
	_, err := s.boxes.Ask(ctx, &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_ListBoxes{ListBoxes: &launcherv1alpha1.ListBoxes{}}})
	return err
}

func (s *service) register() error {
	command, err := proto.Marshal(&commandv1alpha1.Values{Os: runtime.GOOS, Shell: shell, Folder: s.told.GetFolder(), User: user, MaxOutputBytes: maxOutput})
	if err != nil {
		return err
	}
	file, err := proto.Marshal(&filesv1alpha1.Values{Folder: s.told.GetFolder(), MaxContentBytes: files.MaxContent})
	if err != nil {
		return err
	}
	return s.core.Register(&pluginv1alpha1.RegisterUnit{
		Unit: s.unit, Identity: s.told.GetIdentity(), Reach: pluginv1alpha1.Reach_REACH_IN_BOX,
		Devices: []*pluginv1alpha1.DeviceOffer{
			{Name: s.unit + ".command", Kind: s.core.Kind(CommandKind), Values: command, Limits: &corev1alpha1.DeviceLimits{Neutral: "starts no new command"}},
			{Name: s.unit + ".files", Kind: s.core.Kind(FilesKind), Values: file, Limits: &corev1alpha1.DeviceLimits{Neutral: "begins no new action"}},
		},
	})
}

// takenOut registers the unit again. The core asks about what was open, so nothing is told of it before.
func (s *service) takenOut() {
	s.mu.Lock()
	for _, c := range s.commands {
		c.drop()
	}
	clear(s.commands)
	for c := range s.waiting {
		c.stop = stopSilently
	}
	s.registered = false
	s.mu.Unlock()
	go func() {
		if err := s.boxes.Wait(s.ctx); err != nil {
			return
		}
		s.mu.Lock()
		again := !s.registered && s.told != nil
		s.registered = s.registered || again
		s.mu.Unlock()
		if again {
			if err := s.register(); err != nil {
				s.fail(err)
			}
		}
	}()
}

func (s *service) report(name sending, report *pluginv1alpha1.ActionReport) {
	report.RepeatKey, report.Sending = name.key, name.number
	s.send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionReport{ActionReport: report}})
}

func (s *service) end(name sending, end *corev1alpha1.End) {
	if end.GetEndedNs() == 0 {
		end.EndedNs = s.core.NowNs()
	}
	s.report(name, &pluginv1alpha1.ActionReport{Report: &pluginv1alpha1.ActionReport_Ended{Ended: end}})
}

func (s *service) notStarted(name sending) {
	s.report(name, &pluginv1alpha1.ActionReport{Report: &pluginv1alpha1.ActionReport_NotStarted{NotStarted: &pluginv1alpha1.NotStarted{}}})
}

// left is how long an action may still wait for its start.
func (s *service) left(expiresNs int64) time.Duration {
	return max(time.Duration(expiresNs-s.core.NowNs()), 0)
}
