package launcher

import (
	"errors"
	"os"

	pluginv1beta1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1beta1"
)

func (l *service) CheckUnit(reach pluginv1beta1.Reach) (*os.File, error) {
	switch reach {
	case pluginv1beta1.Reach_REACH_IN_BOX, pluginv1beta1.Reach_REACH_ELSEWHERE:
		return nil, nil
	case pluginv1beta1.Reach_REACH_THIS_MACHINE:
		return l.machine.unitOutside()
	case pluginv1beta1.Reach_REACH_UNSPECIFIED:
	}
	// Also a reach that a later release added.
	return nil, errors.New("it is not said where the unit acts")
}
