package launcher

import (
	"errors"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

func (l *service) CheckUnit(unit string, reach pluginv1alpha1.Reach) error {
	l.unitsMu.Lock()
	defer l.unitsMu.Unlock()
	switch reach {
	case pluginv1alpha1.Reach_REACH_IN_BOX, pluginv1alpha1.Reach_REACH_ELSEWHERE:
		l.forgetUnit(unit)
		return nil
	case pluginv1alpha1.Reach_REACH_THIS_MACHINE:
		if l.units[unit] != nil {
			return nil
		}
		held, err := l.machine.unitOutside()
		if err != nil {
			return err
		}
		l.units[unit] = held
		return nil
	case pluginv1alpha1.Reach_REACH_UNSPECIFIED:
	}
	// Also a reach that a later release added.
	return errors.New("it is not said where the unit acts")
}

func (l *service) ForgetUnit(unit string) {
	l.unitsMu.Lock()
	defer l.unitsMu.Unlock()
	l.forgetUnit(unit)
}

func (l *service) ForgetUnits() {
	l.unitsMu.Lock()
	defer l.unitsMu.Unlock()
	for unit := range l.units {
		l.forgetUnit(unit)
	}
}

func (l *service) forgetUnit(unit string) {
	if held := l.units[unit]; held != nil {
		// Nothing was written to it, so there is nothing that closing could fail to keep.
		_ = release(held)
		delete(l.units, unit)
	}
}
