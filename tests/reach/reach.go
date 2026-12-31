//go:build linux

// Package reach gives the fakes of a test an address that the gateway of a box opens. A gateway opens none
// of its own machine, so a container on Docker's bridge carries the connections to Unix sockets of this
// machine. A firewall that lets no container call the machine is not in the way of that.
package reach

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
	"fmt"
	"math/big"
	"net"
	"net/http"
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

// Authority is the variable that names a folder with `ca.pem` and `ca.key`, an authority that this machine's
// own store of certificates trusts. CI makes one for each run.
const Authority = "ADAM_BOT_CA"

const (
	within = 60 * time.Second
	port   = "8443"
)

// Open serves the handler over TLS until the test ends, and returns its `<address>:<port>`. The certificate is
// of Authority, which has to be set.
func Open(t *testing.T, handler http.Handler) string {
	t.Helper()
	// Readable by the container's user, who is nobody.
	folder, err := os.MkdirTemp("", "reach-")
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, os.RemoveAll(folder)) })
	require.NoError(t, os.Chmod(folder, 0o755))
	socket := filepath.Join(folder, "socket")
	listener, err := net.Listen("unix", socket)
	require.NoError(t, err)
	require.NoError(t, os.Chmod(socket, 0o666))
	var certificate atomic.Pointer[tls.Certificate]
	server := &http.Server{Handler: handler, ReadHeaderTimeout: within, TLSConfig: &tls.Config{
		GetCertificate: func(*tls.ClientHelloInfo) (*tls.Certificate, error) { return certificate.Load(), nil },
	}}
	go func() { _ = server.ServeTLS(listener, "", "") }()
	t.Cleanup(func() { _ = server.Close() })

	id := docker(t, "run", "--detach", "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
		"--user", "65534:65534", "--volume", folder+":/reach:ro", image(t), "/forward", ":"+port+"=/reach/socket")
	t.Cleanup(func() {
		if t.Failed() {
			t.Logf("forwarder:\n%s", docker(t, "logs", id))
		}
		docker(t, "rm", "--force", id)
	})
	at := docker(t, "inspect", "--format", "{{.NetworkSettings.Networks.bridge.IPAddress}}", id)
	certificate.Store(issue(t, net.ParseIP(at)))
	address := net.JoinHostPort(at, port)
	require.Eventually(t, func() bool {
		conn, err := net.DialTimeout("tcp", address, time.Second)
		if err == nil {
			_ = conn.Close()
		}
		return err == nil
	}, within, 20*time.Millisecond, "the forwarder does not listen at %s", address)
	return address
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

// made is the one image of a run of tests. It holds the forwarder alone, so nothing is pulled.
var made struct {
	sync.Mutex
	name string
}

func image(t *testing.T) string {
	t.Helper()
	made.Lock()
	defer made.Unlock()
	if made.name != "" {
		return made.name
	}
	program := filepath.Join(t.TempDir(), "forward")
	build := exec.Command("go", "build", "-o", program, "github.com/garamsh/adam/tests/reach/forward")
	// Static, for a container that holds nothing else.
	build.Env = append(os.Environ(), "CGO_ENABLED=0")
	output, err := build.CombinedOutput()
	require.NoError(t, err, "build the forwarder: %s", output)
	content, err := os.ReadFile(program)
	require.NoError(t, err)
	var archive bytes.Buffer
	files := tar.NewWriter(&archive)
	require.NoError(t, files.WriteHeader(&tar.Header{Name: "forward", Mode: 0o555, Size: int64(len(content))}))
	_, err = files.Write(content)
	require.NoError(t, err)
	require.NoError(t, files.Close())
	ctx, cancel := context.WithTimeout(context.Background(), within)
	defer cancel()
	name := fmt.Sprintf("adam-test-reach:%d", os.Getpid())
	command := exec.CommandContext(ctx, "docker", "import", "-", name)
	command.Stdin = &archive
	output, err = command.CombinedOutput()
	require.NoError(t, err, "docker import: %s", output)
	made.name = name
	return name
}

// Remove removes the image, which Open made, when the tests have ended.
func Remove() error {
	made.Lock()
	defer made.Unlock()
	if made.name == "" {
		return nil
	}
	if output, err := exec.Command("docker", "rmi", "--force", made.name).CombinedOutput(); err != nil {
		return fmt.Errorf("remove the image %s: %w: %s", made.name, err, output)
	}
	made.name = ""
	return nil
}

// issue makes the certificate of the fakes at this address, signed by Authority.
func issue(t *testing.T, address net.IP) *tls.Certificate {
	t.Helper()
	folder := os.Getenv(Authority)
	pair, err := tls.LoadX509KeyPair(filepath.Join(folder, "ca.pem"), filepath.Join(folder, "ca.key"))
	require.NoError(t, err, Authority)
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
