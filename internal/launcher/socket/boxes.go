package socket

import (
	"errors"
	"fmt"
	"os"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/launcher"
	launcherv1beta1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1beta1"
)

func (s *Server) serveBoxes(p *peer) {
	read(p, func() *launcherv1beta1.SandboxToLauncher { return &launcherv1beta1.SandboxToLauncher{} },
		func(m *launcherv1beta1.SandboxToLauncher, files []*os.File) error {
			if len(files) > 0 {
				closeAll(files)
				return errors.New("open files came with a request that takes none")
			}
			var failed error
			p.answer(func() proto.Message {
				answer, err := s.sandboxAnswer(m)
				if err != nil {
					failed = err
					return nil
				}
				answer.Id = m.GetId()
				return answer
			})
			return failed
		})
}

func (s *Server) sandboxAnswer(m *launcherv1beta1.SandboxToLauncher) (*launcherv1beta1.LauncherToSandbox, error) {
	state := func(state *launcherv1beta1.BoxState, err error) (*launcherv1beta1.LauncherToSandbox, error) {
		if err != nil {
			return nil, err
		}
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxState{BoxState: state}}, nil
	}
	switch request := m.GetRequest().(type) {
	case *launcherv1beta1.SandboxToLauncher_GetUnit:
		unit, err := s.service.Unit()
		if err != nil {
			return nil, err
		}
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_Unit{Unit: unit}}, nil
	case *launcherv1beta1.SandboxToLauncher_OpenBox:
		return s.openBox(request.OpenBox), nil
	case *launcherv1beta1.SandboxToLauncher_LookAtBox:
		return state(s.service.LookAtBox(request.LookAtBox.GetName()))
	case *launcherv1beta1.SandboxToLauncher_SignalBox:
		return state(s.service.SignalBox(request.SignalBox))
	case *launcherv1beta1.SandboxToLauncher_ForgetBox:
		key := request.ForgetBox.GetRepeatKey()
		if err := s.service.ForgetBox(key); err != nil {
			return nil, err
		}
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxForgotten{
			BoxForgotten: &launcherv1beta1.BoxForgotten{RepeatKey: key},
		}}, nil
	case *launcherv1beta1.SandboxToLauncher_EraseBoxes:
		prefix := request.EraseBoxes.GetKeyPrefix()
		if err := s.service.EraseBoxes(prefix); err != nil {
			return nil, err
		}
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxesErased{
			BoxesErased: &launcherv1beta1.BoxesErased{KeyPrefix: prefix},
		}}, nil
	case *launcherv1beta1.SandboxToLauncher_ListBoxes:
		boxes, err := s.service.Boxes()
		if err != nil {
			return nil, err
		}
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxListing{
			BoxListing: &launcherv1beta1.BoxListing{Boxes: boxes},
		}}, nil
	default:
		return nil, fmt.Errorf("the connection asked for something this launcher does not know")
	}
}

func (s *Server) openBox(open *launcherv1beta1.OpenBox) *launcherv1beta1.LauncherToSandbox {
	output, err := s.service.OpenBox(open)
	switch {
	case err == nil:
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxOpened{
			BoxOpened: &launcherv1beta1.BoxOpened{Name: open.GetName(), OutputPath: output},
		}}
	case errors.Is(err, launcher.ErrBoxExists):
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxExists{
			BoxExists: &launcherv1beta1.BoxExists{Name: open.GetName()},
		}}
	default:
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxNotOpened{
			BoxNotOpened: &launcherv1beta1.BoxNotOpened{Name: open.GetName(), Reason: err.Error()},
		}}
	}
}
