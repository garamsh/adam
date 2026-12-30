package modelapi

import (
	"errors"
	"fmt"
	"net/netip"
	"net/url"
	"strconv"
	"strings"
	"unicode"

	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

const baseURLSetting = "base_url"

// errThisMachine is for an address of the machine the brain runs on. The box's gateway opens none,
// whatever its hosts name.
var errThisMachine = errors.New("the setting base_url names this machine: a model on this machine cannot be reached from the brain's box")

// The prefixes of IPv6 addresses that carry an IPv4 address: NAT64's well-known one (RFC 6052) and
// the IPv4-compatible one (RFC 4291).
var (
	nat64        = netip.MustParsePrefix("64:ff9b::/96")
	v4Compatible = netip.MustParsePrefix("::/96")
)

// BaseURL reads the one setting of such a brain, base_url: the address of the model's API, when it
// is not the provider's own. An error does not repeat the address, which may hold a password.
func BaseURL(info *pluginv1.StartInfo) (string, error) {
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
