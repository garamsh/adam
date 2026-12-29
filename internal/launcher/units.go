package launcher

import (
	"errors"
	"os"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

func (l *service) CheckUnit(reach pluginv1alpha1.Reach) (*os.File, error) {
	switch reach {
	case pluginv1alpha1.Reach_REACH_IN_BOX, pluginv1alpha1.Reach_REACH_ELSEWHERE:
		return nil, nil
	case pluginv1alpha1.Reach_REACH_THIS_MACHINE:
		return l.machine.unitOutside()
	case pluginv1alpha1.Reach_REACH_UNSPECIFIED:
	}
	// Also a reach that a later release added.
	return nil, errors.New("it is not said where the unit acts")
}
