package tools

import (
	"errors"
	"fmt"
	"math"
	"net"
	"net/url"
	"slices"
	"time"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// gatewayEndpoint is the name of the endpoint of sluice.
const gatewayEndpoint = "gateway"

// Settings are what the spec says for one tool server's connection.
type Settings struct {
	// URL is the server's Streamable HTTP endpoint.
	URL string
	// Gateway is the path of the box's HTTP proxy. Empty: the box has none.
	Gateway string
	// Header and Value carry the placeholder of the server's key. Empty: the server needs no key.
	Header, Value string
	// CallTimeout is how long a call waits for its answer. 0: DefaultCallTimeout.
	CallTimeout time.Duration
	// OnlyReads names the tools that only read.
	OnlyReads []string
}

// ReadSettings reads the settings of the connection from what it was started with:
//
//	url              the server's endpoint, http or https; needed
//	call_timeout_ms  how long one call may take
//	only_reads       names of the tools that only read
//	key              where the server needs a key: {secret, header, prefix}. `secret` names a secret
//	                 of the box, `header` is Authorization and `prefix` "Bearer " unless they say else.
//
// A setting that is none of these is refused.
func ReadSettings(info *pluginv1alpha1.StartInfo) (Settings, error) {
	var settings Settings
	for _, endpoint := range info.GetEndpoints() {
		if endpoint.GetName() == gatewayEndpoint {
			settings.Gateway = endpoint.GetPath()
		}
	}

	values := info.GetSettings().AsMap()
	if err := only(values, "url", "call_timeout_ms", "only_reads", "key"); err != nil {
		return Settings{}, err
	}
	var ok bool
	if settings.URL, ok = values["url"].(string); !ok || settings.URL == "" {
		return Settings{}, errors.New("the setting url is missing")
	}
	address, err := url.Parse(settings.URL)
	if err != nil || address.Hostname() == "" || (address.Scheme != "http" && address.Scheme != "https") {
		return Settings{}, errors.New("the setting url is not an http or https address")
	}
	if value, set := values["call_timeout_ms"]; set {
		ms, ok := value.(float64)
		if !ok || ms < 1 || ms > math.MaxInt32 || ms != math.Trunc(ms) {
			return Settings{}, errors.New("the setting call_timeout_ms is not a positive whole number")
		}
		settings.CallTimeout = time.Duration(ms) * time.Millisecond
	}
	if value, set := values["only_reads"]; set {
		names, ok := value.([]any)
		if !ok {
			return Settings{}, errors.New("the setting only_reads is not a list of names")
		}
		for _, name := range names {
			s, ok := name.(string)
			if !ok {
				return Settings{}, errors.New("the setting only_reads is not a list of names")
			}
			settings.OnlyReads = append(settings.OnlyReads, s)
		}
	}
	if value, set := values["key"]; set {
		if err := settings.readKey(value, address, info); err != nil {
			return Settings{}, err
		}
	}
	return settings, nil
}

func (s *Settings) readKey(value any, address *url.URL, info *pluginv1alpha1.StartInfo) error {
	key, ok := value.(map[string]any)
	if !ok {
		return errors.New("the setting key is not an object")
	}
	if err := only(key, "secret", "header", "prefix"); err != nil {
		return err
	}
	text := map[string]string{"header": "Authorization", "prefix": "Bearer "}
	for name, value := range key {
		if text[name], ok = value.(string); !ok {
			return fmt.Errorf("the setting key.%s is not a text", name)
		}
	}
	if text["header"] == "" {
		return errors.New("the setting key.header is empty")
	}
	port := address.Port()
	if port == "" {
		// The gateway carries an http address on over TLS, to the port of TLS.
		port = "443"
	}
	host := net.JoinHostPort(address.Hostname(), port)
	for _, secret := range info.GetSecrets() {
		if secret.GetName() != text["secret"] {
			continue
		}
		if !slices.Contains(secret.GetHosts(), host) {
			return fmt.Errorf("the secret %q is not for %s", secret.GetName(), host)
		}
		s.Header, s.Value = text["header"], text["prefix"]+secret.GetPlaceholder()
		return nil
	}
	return fmt.Errorf("the box has no secret %q", text["secret"])
}

func only(values map[string]any, names ...string) error {
	for name := range values {
		if !slices.Contains(names, name) {
			return fmt.Errorf("there is no setting %q", name)
		}
	}
	return nil
}
