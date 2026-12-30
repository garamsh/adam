package voice

import (
	"context"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// Core is the brain's session with the core.
type Core interface {
	// Next returns the next thing the core says.
	Next(ctx context.Context) (*plugin.Event, error)
	Send(message *pluginv1.PluginToCore) error
	// HaltDone answers a halt and a release.
	HaltDone(epoch uint64, unconfirmed ...*corev1.UnconfirmedStop) error
}
