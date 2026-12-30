package modelapi

import (
	"context"
	"errors"
	"net"
	"net/http"
	"net/url"
	"slices"

	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// gatewayEndpoint is the name of the endpoint that leads to a network.
const gatewayEndpoint = "gateway"

// ErrGatewayRefused is returned by a connection of the client when the box's gateway does not let it
// be made.
var ErrGatewayRefused = errors.New("the box's gateway refused the address")

// NewClient returns a client whose connections go through the box's door, an HTTP proxy on a
// Unix socket. Without one the key would leave by a way that no spec allows, so there is no client.
func NewClient(endpoints []*pluginv1.Endpoint) (*http.Client, error) {
	at := slices.IndexFunc(endpoints, func(e *pluginv1.Endpoint) bool { return e.GetName() == gatewayEndpoint })
	if at < 0 {
		return nil, errors.New("the start gave no gateway endpoint: the hosts of the brain's box have to name the model API's")
	}
	path := endpoints[at].GetPath()
	transport, ok := http.DefaultTransport.(*http.Transport)
	if !ok {
		return nil, errors.New("the default transport was replaced")
	}
	transport = transport.Clone()
	// The address only names the proxy: every connection is one to the socket. The environment's
	// proxies are not read.
	transport.Proxy = func(*http.Request) (*url.URL, error) { return &url.URL{Scheme: "http", Host: gatewayEndpoint}, nil }
	// The gateway's refusal comes as the answer to the CONNECT, before any word of the model's API.
	transport.OnProxyConnectResponse = func(_ context.Context, _ *url.URL, _ *http.Request, response *http.Response) error {
		if response.StatusCode == http.StatusForbidden {
			return ErrGatewayRefused
		}
		return nil
	}
	transport.DialContext = func(ctx context.Context, _, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, "unix", path)
	}
	return &http.Client{Transport: transport}, nil
}

// WithoutRedirects is the client that follows none: the key goes to the address it is meant for.
func WithoutRedirects(client *http.Client) *http.Client {
	kept := *client
	kept.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	return &kept
}
