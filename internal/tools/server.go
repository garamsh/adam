package tools

import "context"

// Server is one tool server, whatever its protocol.
type Server interface {
	// Connect opens a session with the server.
	Connect(ctx context.Context) (Session, error)
}
