//go:build unix

// Package session runs the brain as a plugin: it opens the session with the core on what the
// process inherited, and carries the brain's messages and clock over it.
package session

import (
	"context"
	"errors"
	"fmt"
	"math/rand/v2"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"os"
	"os/signal"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"time"
	"unicode"

	"github.com/garamsh/adam/internal/brain"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

const (
	// gatewayEndpoint is the name of the endpoint that leads to a network.
	gatewayEndpoint = "gateway"
	baseURLSetting  = "base_url"
)

// Model is the model API the program is built with.
type Model struct {
	// Provider is the name under which a spec lists its models.
	Provider string
	// New returns the adapter for a key, sending its requests through a client to an address. An
	// empty address is the provider's own.
	New func(key string, client *http.Client, baseURL string) brain.Provider
}

// Main is all the program does: it forbids dumps, takes what it inherited and runs the brain until
// the core is lost or the process is told to end. Being told to end is no error.
func Main(version string, model Model) error {
	// Before the key is read.
	if err := ForbidDumps(); err != nil {
		return err
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	in, err := plugin.Inherit()
	if err != nil {
		return err
	}
	if err := Run(ctx, in, version, model); err != nil && ctx.Err() == nil {
		return err
	}
	return nil
}

// usableKinds gives the packages of the kinds that this brain can use. It is not given a device of
// another.
func usableKinds() (map[string]*kind.Package, error) {
	common, err := kind.Common()
	if err != nil {
		return nil, fmt.Errorf("read the common kinds: %w", err)
	}
	usable := map[string]*kind.Package{}
	for _, name := range []string{
		"adam.garam.sh/text/v1alpha1", "adam.garam.sh/command/v1alpha1",
		"adam.garam.sh/files/v1alpha1", "adam.garam.sh/tools/v1alpha1",
	} {
		if common[name] == nil {
			return nil, fmt.Errorf("this build lacks the kind %s", name)
		}
		usable[name] = common[name]
	}
	return usable, nil
}

// Run says hello to the core and runs the brain until the core is lost or ctx ends.
func Run(ctx context.Context, in *plugin.Inherited, version string, model Model) error {
	if in.Key == nil {
		return errors.New("the start gave no key for the model's API")
	}
	baseURL, err := readBaseURL(in.Info)
	if err != nil {
		return err
	}
	client, err := gatewayClient(in.Info.GetEndpoints())
	if err != nil {
		return err
	}
	kinds, err := usableKinds()
	if err != nil {
		return err
	}
	// Waiting for the core's welcome does not look at ctx: the closed socket ends it.
	stop := context.AfterFunc(ctx, func() { _ = in.Main.Close() })
	opened, err := plugin.Open(in.Main, in.Halt, &pluginv1.Hello{Program: "adam-brain-llm", Version: version, Role: pluginv1.Role_ROLE_BRAIN}, kinds)
	stop()
	if err != nil {
		return fmt.Errorf("open the session: %w", err)
	}
	// The process is ending: what could not be sent is lost with it.
	defer func() { _ = opened.Close() }()

	core := &core{session: opened}
	service, err := brain.NewService(core, model.New(in.Key.Expose(), client, baseURL), core, brain.Config{
		Settings: in.Info.GetBrain(),
		Provider: model.Provider,
		RunID:    opened.Welcome().GetRunId(),
		Jitter:   rand.Float64,
	})
	if err != nil {
		return fmt.Errorf("start the brain: %w", err)
	}
	return service.Run(ctx)
}

// errThisMachine is for an address of the machine the brain runs on. The box's gateway opens none,
// whatever its hosts name.
var errThisMachine = errors.New("the setting base_url names this machine: a model on this machine cannot be reached from the brain's box")

// The prefixes of IPv6 addresses that carry an IPv4 address: NAT64's well-known one (RFC 6052) and
// the IPv4-compatible one (RFC 4291).
var (
	nat64        = netip.MustParsePrefix("64:ff9b::/96")
	v4Compatible = netip.MustParsePrefix("::/96")
)

// readBaseURL reads the one setting of the brain, base_url: the address of the model's API, when it
// is not the provider's own. An error does not repeat the address, which may hold a password.
func readBaseURL(info *pluginv1.StartInfo) (string, error) {
	values := info.GetSettings().AsMap()
	for name := range values {
		if name != baseURLSetting {
			return "", fmt.Errorf("the setting %s is not one of the brain", name)
		}
	}
	value, set := values[baseURLSetting]
	if !set {
		return "", nil
	}
	text, _ := value.(string)
	address, err := url.Parse(text)
	switch {
	case err != nil || address.Hostname() == "":
		return "", errors.New("the setting base_url is not an address")
	case address.User != nil || address.RawQuery != "" || address.ForceQuery || strings.Contains(text, "#"):
		return "", errors.New("the setting base_url holds a user name, a query or a fragment")
	}
	if err := checkHost(address.Hostname()); err != nil {
		return "", err
	}
	if address.Scheme != "https" {
		return "", errors.New("the setting base_url is not https")
	}
	port := address.Port()
	// No port is the one of https. A colon with nothing after it is none.
	if port == "" && !strings.HasSuffix(address.Host, ":") {
		return text, nil
	}
	if number, err := strconv.ParseUint(port, 10, 16); err != nil || number == 0 {
		return "", errors.New("the setting base_url has a port that is not from 1 to 65535")
	}
	return text, nil
}

// checkHost refuses a host that names this machine, and one that is neither a name nor an IP address
// as written in full.
func checkHost(host string) error {
	// A client reads other letters and dots as ASCII ones, so another spelling of a name would get past
	// what follows.
	if strings.HasPrefix(host, ".") || strings.Contains(host, "..") || strings.ContainsFunc(host, func(r rune) bool { return r > unicode.MaxASCII }) {
		return errors.New("the setting base_url names a host that is not in ASCII or has an empty label: write an international name in its xn-- form")
	}
	name := strings.TrimSuffix(strings.ToLower(host), ".")
	if name == "localhost" || strings.HasSuffix(name, ".localhost") {
		return errThisMachine
	}
	ip, err := netip.ParseAddr(host)
	if err != nil {
		// A resolver reads a name that ends in a number, as 127.1 or 2130706433, as an address.
		if last := name[strings.LastIndexByte(name, '.')+1:]; isNumber(last) {
			return errors.New("the setting base_url holds numbers that are not an IP address written in full")
		}
		return nil
	}
	ip = ip.WithZone("").Unmap()
	// An IPv6 address may carry an IPv4 address in its last 32 bits.
	if nat64.Contains(ip) || v4Compatible.Contains(ip) && !ip.IsLoopback() && !ip.IsUnspecified() {
		bytes := ip.As16()
		ip = netip.AddrFrom4([4]byte(bytes[12:]))
	}
	if ip.IsLoopback() || ip.IsUnspecified() {
		return errThisMachine
	}
	return nil
}

// isNumber says whether a label of a name is a number, in decimal or in hexadecimal.
func isNumber(label string) bool {
	digits := "0123456789"
	if hex, ok := strings.CutPrefix(label, "0x"); ok {
		label, digits = hex, digits+"abcdef"
	}
	return label != "" && strings.Trim(label, digits) == ""
}

// gatewayClient returns a client whose connections go through the box's door, an HTTP proxy on a
// Unix socket. Without one the key would leave by a way that no spec allows, so there is no client.
func gatewayClient(endpoints []*pluginv1.Endpoint) (*http.Client, error) {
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
			return brain.ErrGatewayRefused
		}
		return nil
	}
	transport.DialContext = func(ctx context.Context, _, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, "unix", path)
	}
	return &http.Client{Transport: transport}, nil
}

// core is the session as the brain's channel and clock. The brain has no device, so no action
// reaches it.
type core struct {
	session *plugin.Session
}

// Next returns the next message, and answers a halt and a release: the brain has no device to
// bring to rest.
func (c *core) Next(ctx context.Context) (brain.Message, error) {
	for {
		event, err := c.session.Next(ctx)
		switch {
		case err != nil:
			return brain.Message{}, err
		case event.Halt != nil:
			if err := c.session.HaltDone(event.Halt.GetEpoch()); err != nil {
				return brain.Message{}, fmt.Errorf("answer a halt: %w", err)
			}
			return brain.Message{Halt: true}, nil
		case event.Release != nil:
			if err := c.session.HaltDone(event.Release.GetEpoch()); err != nil {
				return brain.Message{}, fmt.Errorf("answer a release: %w", err)
			}
		case event.Message != nil:
			return brain.Message{From: event.Message}, nil
		}
	}
}

func (c *core) Send(message *pluginv1.PluginToCore) error {
	return c.session.Send(message)
}

func (c *core) NowNs() int64 { return c.session.NowNs() }

func (c *core) After(d time.Duration) <-chan time.Time { return time.After(d) }

var _ interface {
	brain.Core
	brain.Clock
} = (*core)(nil)
