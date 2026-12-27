package mcp

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"strconv"

	"github.com/modelcontextprotocol/go-sdk/jsonrpc"
)

// said says what kind of error err is, and the status of the response where it was no success.
// The error's own text is left out: it may hold what the server wrote, or the server's address with
// its query, and either may hold the key.
func said(err error, status int) string {
	if err == nil {
		return ""
	}
	text := kind(err)
	if status >= http.StatusMultipleChoices {
		text += ", HTTP status " + strconv.Itoa(status)
	}
	return text
}

// explain is said of an error of a request whose transport was noted.
func (n *noted) explain(err error) string {
	if network := n.network.Load(); network != nil {
		return said(network, 0)
	}
	return said(err, int(n.status.Load()))
}

func kind(err error) string {
	for _, own := range []error{errSecondSending, errTooLong, errTooManyPages, errNoPlace} {
		if errors.Is(err, own) {
			return own.Error()
		}
	}
	var wire *jsonrpc.Error
	var network *net.OpError
	switch {
	case errors.As(err, &wire):
		return "JSON-RPC error " + strconv.FormatInt(wire.Code, 10)
	case errors.Is(err, context.DeadlineExceeded):
		return "timed out"
	case errors.Is(err, context.Canceled):
		return "cancelled"
	case errors.As(err, &network):
		return "the network failed at " + network.Op
	case errors.Is(err, io.EOF), errors.Is(err, io.ErrUnexpectedEOF):
		return "the connection ended"
	}
	return "the request failed"
}
