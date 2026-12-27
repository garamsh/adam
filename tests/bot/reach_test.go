//go:build linux

package bot_test

import (
	"archive/tar"
	"bytes"
	"context"
	"crypto"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"math/big"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

// caVariable names a folder with `ca.pem` and `ca.key`, an authority that this machine's own store of
// certificates trusts. CI makes one for each run. With it set, what a scenario needs of the model has
// to work; without it, those scenarios are skipped.
const caVariable = "ADAM_BOT_CA"

const (
	noCA      = "blocked: " + caVariable + " names no authority that this machine trusts, so no brain in a box can ask the fake model"
	modelPort = "8443"
	toolPort  = "8444"
)

// addresses are where a box's gateway reaches the fakes, each `<address>:<port>`.
type addresses struct{ model, tools string }

// reach serves the model at 127.0.0.1 and the tool server over TLS, at an address that a gateway opens:
// that of a container on Docker's bridge. The container carries the connections to Unix sockets of this
// machine, so a firewall that lets no container call the machine is not in the way.
func reach(t *testing.T, model string, tools http.Handler) addresses {
	t.Helper()
	// Readable by the container's user, who is nobody.
	sockets, err := os.MkdirTemp("", "fakes-")
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, os.RemoveAll(sockets)) })
	require.NoError(t, os.Chmod(sockets, 0o755))
	var certificate atomic.Pointer[tls.Certificate]
	serve := func(socket string, handler http.Handler) {
		listener, err := net.Listen("unix", filepath.Join(sockets, socket))
		require.NoError(t, err)
		require.NoError(t, os.Chmod(filepath.Join(sockets, socket), 0o666))
		server := &http.Server{Handler: handler, ReadHeaderTimeout: within, TLSConfig: &tls.Config{
			GetCertificate: func(*tls.ClientHelloInfo) (*tls.Certificate, error) { return certificate.Load(), nil },
		}}
		go func() { _ = server.ServeTLS(listener, "", "") }()
		t.Cleanup(func() { _ = server.Close() })
	}
	serve("model", httputil.NewSingleHostReverseProxy(&url.URL{Scheme: "http", Host: model}))
	serve("tools", tools)

	id := docker(t, "run", "--detach", "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
		"--user", "65534:65534", "--volume", sockets+":/fakes:ro",
		forwarder(t), "/forward", ":"+modelPort+"=/fakes/model", ":"+toolPort+"=/fakes/tools")
	t.Cleanup(func() {
		if t.Failed() {
			t.Logf("forwarder:\n%s", docker(t, "logs", id))
		}
		docker(t, "rm", "--force", id)
	})
	address := docker(t, "inspect", "--format", "{{.NetworkSettings.Networks.bridge.IPAddress}}", id)
	certificate.Store(issue(t, net.ParseIP(address)))
	at := addresses{model: net.JoinHostPort(address, modelPort), tools: net.JoinHostPort(address, toolPort)}
	for _, a := range []string{at.model, at.tools} {
		require.Eventually(t, func() bool {
			conn, err := net.DialTimeout("tcp", a, time.Second)
			if err == nil {
				_ = conn.Close()
			}
			return err == nil
		}, within, 20*time.Millisecond, "the forwarder does not listen at %s", a)
	}
	return at
}

func docker(t *testing.T, arguments ...string) string {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), within)
	defer cancel()
	var said, failed bytes.Buffer
	command := exec.CommandContext(ctx, "docker", arguments...)
	command.Stdout, command.Stderr = &said, &failed
	require.NoError(t, command.Run(), "docker %s: %s", strings.Join(arguments, " "), failed.String())
	return strings.TrimSpace(said.String())
}

// image holds the one image of a run of these tests, made from the built forwarder alone, so nothing is
// pulled.
var image struct {
	sync.Once
	name string
}

func forwarder(t *testing.T) string {
	t.Helper()
	image.Do(func() {
		program, err := os.ReadFile(filepath.Join(programs, "forward"))
		require.NoError(t, err)
		var content bytes.Buffer
		archive := tar.NewWriter(&content)
		require.NoError(t, archive.WriteHeader(&tar.Header{Name: "forward", Mode: 0o555, Size: int64(len(program))}))
		_, err = archive.Write(program)
		require.NoError(t, err)
		require.NoError(t, archive.Close())
		name := "adam-bot-forward:" + strings.ToLower(filepath.Base(programs))
		ctx, cancel := context.WithTimeout(context.Background(), within)
		defer cancel()
		command := exec.CommandContext(ctx, "docker", "import", "-", name)
		command.Stdin = &content
		said, err := command.CombinedOutput()
		require.NoError(t, err, "docker import: %s", said)
		image.name = name
	})
	require.NotEmpty(t, image.name, "the image of the forwarder was not made")
	return image.name
}

// removeImage removes the image when the tests have ended.
func removeImage() error {
	if image.name == "" {
		return nil
	}
	return exec.Command("docker", "rmi", "--force", image.name).Run()
}

// issue makes the certificate of the fakes at this address, signed by the authority of caVariable.
func issue(t *testing.T, address net.IP) *tls.Certificate {
	t.Helper()
	folder := os.Getenv(caVariable)
	pair, err := tls.LoadX509KeyPair(filepath.Join(folder, "ca.pem"), filepath.Join(folder, "ca.key"))
	require.NoError(t, err, caVariable)
	authority, err := x509.ParseCertificate(pair.Certificate[0])
	require.NoError(t, err)
	signer, ok := pair.PrivateKey.(crypto.Signer)
	require.True(t, ok)
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	require.NoError(t, err)
	der, err := x509.CreateCertificate(rand.Reader, &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "adam test fake"},
		NotBefore: time.Now().Add(-time.Minute), NotAfter: time.Now().Add(time.Hour),
		IPAddresses: []net.IP{address}, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}, authority, &key.PublicKey, signer)
	require.NoError(t, err)
	return &tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key}
}

// The scenarios would skip or time out for want of the way to the model; this says which part is not
// there. The client trusts what the machine trusts, as the brain in its box does.
func TestOneBot_TheFakesAnswerAtAnAddressThatAGatewayOpens(t *testing.T) {
	if os.Getenv(caVariable) == "" {
		t.Skip(noCA)
	}
	at := reach(t, fakeModel(t), toolServer(t, &atomic.Int32{}))
	client := &http.Client{Timeout: within, Transport: &http.Transport{}}
	for _, address := range []string{at.model, at.tools} {
		response, err := client.Get("https://" + address + "/")
		require.NoError(t, err)
		assert.NoError(t, response.Body.Close())
	}
}
