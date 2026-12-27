package socket

import (
	"context"
	"errors"
	"os"
	"sync"

	"google.golang.org/protobuf/proto"

	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

func (s *Server) serveCore(ctx context.Context, p *peer) {
	// The core tells of its units again on each connection.
	s.service.ForgetUnits()
	defer s.service.ForgetUnits()
	if s.met != nil {
		if pid, err := peerProcess(p); err == nil {
			s.met(pid)
		}
	}
	var ending sync.WaitGroup
	defer ending.Wait()
	read(p, func() *launcherv1alpha1.CoreToLauncher { return &launcherv1alpha1.CoreToLauncher{} },
		func(m *launcherv1alpha1.CoreToLauncher, files []*os.File) error {
			switch request := m.GetRequest().(type) {
			case *launcherv1alpha1.CoreToLauncher_StartPlugin:
				p.answer(func() proto.Message { return s.startPlugin(ctx, m.GetId(), request.StartPlugin, files) })
			case *launcherv1alpha1.CoreToLauncher_EndPlugin:
				// It takes as long as the plugin is given, and other requests do not wait for that.
				ending.Go(func() {
					p.tell(&launcherv1alpha1.LauncherToCore{Id: m.GetId(), Message: &launcherv1alpha1.LauncherToCore_PluginEnded{
						PluginEnded: s.service.EndPlugin(request.EndPlugin),
					}})
				})
			case *launcherv1alpha1.CoreToLauncher_List:
				p.tell(&launcherv1alpha1.LauncherToCore{Id: m.GetId(), Message: &launcherv1alpha1.LauncherToCore_Listing{
					Listing: &launcherv1alpha1.Listing{Plugins: s.service.Plugins()},
				}})
			case *launcherv1alpha1.CoreToLauncher_CheckUnit:
				checked := &launcherv1alpha1.UnitChecked{Allowed: true}
				if err := s.service.CheckUnit(request.CheckUnit.GetUnit(), request.CheckUnit.GetReach()); err != nil {
					checked = &launcherv1alpha1.UnitChecked{Reason: err.Error()}
				}
				p.tell(&launcherv1alpha1.LauncherToCore{Id: m.GetId(), Message: &launcherv1alpha1.LauncherToCore_UnitChecked{UnitChecked: checked}})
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
