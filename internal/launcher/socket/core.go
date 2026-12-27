package socket

import (
	"context"
	"errors"
	"fmt"
	"os"
	"sync"

	"google.golang.org/protobuf/proto"

	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// maxStarts is the most starts that wait for the one before.
const maxStarts = 256

func (s *Server) serveCore(ctx context.Context, p *peer) {
	// The core tells of its units again on each connection.
	s.service.ForgetUnits()
	defer s.service.ForgetUnits()
	pid, err := peerProcess(p)
	if err != nil {
		s.log.Error("the process of the core is not known", "error", err)
		return
	}
	if err := s.service.CoreRuns(pid); err != nil {
		s.log.Error("the core is not served", "error", err)
		return
	}
	if s.met != nil {
		s.met(pid)
	}
	// A start takes as long as a box takes to come up, and an end as long as the plugin is given. Neither
	// holds up the others, but a plugin's end waits for the answer to its start.
	var working sync.WaitGroup
	defer working.Wait()
	starts := make(chan func(), maxStarts)
	defer close(starts)
	working.Go(func() {
		for start := range starts {
			start()
		}
	})
	answered := map[string]chan struct{}{}
	read(p, func() *launcherv1alpha1.CoreToLauncher { return &launcherv1alpha1.CoreToLauncher{} },
		func(m *launcherv1alpha1.CoreToLauncher, files []*os.File) error {
			if request, ok := m.GetRequest().(*launcherv1alpha1.CoreToLauncher_StartPlugin); ok {
				done := make(chan struct{})
				start := func() {
					defer close(done)
					defer closeAll(files)
					p.answer(func() proto.Message { return s.startPlugin(ctx, m.GetId(), request.StartPlugin, files) })
				}
				select {
				case starts <- start:
					answered[request.StartPlugin.GetPlugin()] = done
					return nil
				default:
					closeAll(files)
					return fmt.Errorf("more than %d plugins wait for their start", maxStarts)
				}
			}
			closeAll(files)
			switch request := m.GetRequest().(type) {
			case *launcherv1alpha1.CoreToLauncher_EndPlugin:
				started := answered[request.EndPlugin.GetPlugin()]
				working.Go(func() {
					if started != nil {
						<-started
					}
					p.reply(&launcherv1alpha1.LauncherToCore{Id: m.GetId(), Message: &launcherv1alpha1.LauncherToCore_PluginEnded{
						PluginEnded: s.service.EndPlugin(request.EndPlugin),
					}})
				})
			case *launcherv1alpha1.CoreToLauncher_List:
				p.reply(&launcherv1alpha1.LauncherToCore{Id: m.GetId(), Message: &launcherv1alpha1.LauncherToCore_Listing{
					Listing: &launcherv1alpha1.Listing{Plugins: s.service.Plugins()},
				}})
			case *launcherv1alpha1.CoreToLauncher_CheckUnit:
				checked := &launcherv1alpha1.UnitChecked{Allowed: true}
				if err := s.service.CheckUnit(request.CheckUnit.GetUnit(), request.CheckUnit.GetReach()); err != nil {
					checked = &launcherv1alpha1.UnitChecked{Reason: err.Error()}
				}
				p.reply(&launcherv1alpha1.LauncherToCore{Id: m.GetId(), Message: &launcherv1alpha1.LauncherToCore_UnitChecked{UnitChecked: checked}})
			case *launcherv1alpha1.CoreToLauncher_UnitGone:
				s.service.ForgetUnit(request.UnitGone.GetUnit())
			default:
				return errors.New("the core asked for something this launcher does not know")
			}
			return nil
		})
}

func (s *Server) startPlugin(ctx context.Context, id uint64, start *launcherv1alpha1.StartPlugin, files []*os.File) proto.Message {
	if err := s.service.StartPlugin(ctx, start, files); err != nil {
		return &launcherv1alpha1.LauncherToCore{Id: id, Message: &launcherv1alpha1.LauncherToCore_PluginNotStarted{
			PluginNotStarted: &launcherv1alpha1.PluginNotStarted{Plugin: start.GetPlugin(), Instance: start.GetInstance(), Reason: err.Error()},
		}}
	}
	return &launcherv1alpha1.LauncherToCore{Id: id, Message: &launcherv1alpha1.LauncherToCore_PluginStarted{
		PluginStarted: &launcherv1alpha1.PluginStarted{Plugin: start.GetPlugin(), Instance: start.GetInstance()},
	}}
}
