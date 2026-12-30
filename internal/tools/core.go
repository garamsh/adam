package tools

import (
	"context"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// Core is what the connection needs of its session with the core. *plugin.Session is one.
type Core interface {
	// Next returns the next thing the core says. It is for one goroutine; the other methods may be
	// called from any.
	Next(ctx context.Context) (*plugin.Event, error)
	// Send sends one message.
	Send(message *pluginv1alpha1.PluginToCore) error
	// Report sends a report about one sending of an action.
	Report(report *pluginv1alpha1.ActionReport) error
	// Register registers a unit.
	Register(unit *pluginv1alpha1.RegisterUnit) error
	// HaltDone says that every call has ended, except for those that are not confirmed to have.
	HaltDone(epoch uint64, unconfirmed ...*corev1alpha1.UnconfirmedStop) error
	// Kind returns the version of a kind, as a registration states it.
	Kind(name string) *corev1alpha1.KindVersion
	// NowNs returns the body's clock.
	NowNs() int64
}
