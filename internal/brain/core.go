package brain

import (
	"context"

	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// Message is what arrives from the core.
type Message struct {
	// Halt is set for the halt on the halt socket. From is nil then.
	Halt bool
	// From is the message on the main socket.
	From *pluginv1.CoreToPlugin
}

// Core is the brain's channel to the core, after the core's Welcome.
type Core interface {
	// Next returns the next message. It returns an error when the channel is closed.
	Next(ctx context.Context) (Message, error)
	// Send sends one message.
	Send(message *pluginv1.PluginToCore) error
}
