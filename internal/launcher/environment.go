package launcher

import (
	"fmt"
	"maps"
	"slices"
	"strings"

	"github.com/garamsh/adam/internal/launcher/box"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

// The environment of a box starts empty: nothing of the launcher's own is passed on. The table is in
// docs/architecture/plugins.md, "What a process is started with".

func pluginEnvironment(b *corev1alpha1.Box) []string {
	e := map[string]string{
		"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": "/tmp", "USER": "agent", "LOGNAME": "agent",
		"LANG": "C.UTF-8", "TMPDIR": "/tmp",
	}
	trust(e, b)
	return entries(e)
}

func commandEnvironment(b *corev1alpha1.Box, own map[string]string) ([]string, error) {
	e := map[string]string{
		"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": homeTarget, "USER": "agent", "LOGNAME": "agent",
		"SHELL": "/bin/sh", "TERM": "dumb", "LANG": "C.UTF-8", "TMPDIR": "/tmp",
	}
	if len(b.GetHosts()) > 0 {
		for _, name := range []string{"HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"} {
			e[name] = "http://" + box.ProxyAddress
			e[strings.ToLower(name)] = "http://" + box.ProxyAddress
		}
		e["NO_PROXY"] = "localhost,127.0.0.1,::1"
		e["no_proxy"] = e["NO_PROXY"]
	}
	trust(e, b)
	for _, s := range b.GetSecrets() {
		e["ADAM_SECRET_"+strings.ToUpper(strings.ReplaceAll(s.GetName(), "-", "_"))] = s.GetPlaceholder()
	}
	for name, value := range own {
		if name == "" || strings.ContainsAny(name, "=\x00") || strings.Contains(value, "\x00") {
			return nil, fmt.Errorf("%q is not a variable", name)
		}
		e[name] = value
	}
	return entries(e), nil
}

func trust(e map[string]string, b *corev1alpha1.Box) {
	// The CA is made for the hosts of the secrets.
	if !slices.ContainsFunc(b.GetSecrets(), func(s *corev1alpha1.Secret) bool { return len(s.GetHosts()) > 0 }) {
		return
	}
	for _, name := range []string{"SSL_CERT_FILE", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE", "GIT_SSL_CAINFO", "NODE_EXTRA_CA_CERTS"} {
		e[name] = caTarget
	}
}

func entries(e map[string]string) []string {
	out := make([]string, 0, len(e))
	for _, name := range slices.Sorted(maps.Keys(e)) {
		out = append(out, name+"="+e[name])
	}
	return out
}
