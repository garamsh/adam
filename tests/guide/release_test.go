//go:build linux && guide

package guide_test

import (
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"fmt"
	"math/big"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/require"
)

const host = "dl.garam.sh"

// publish serves the packages as a release has them at https://dl.garam.sh, with their SHA256SUMS, and returns
// the settings that lead curl there.
func publish(t *testing.T, folder string) string {
	t.Helper()
	require.NotEmpty(t, version(), "ADAM_GUIDE_VERSION is the tag that the packages were built for")
	entries, err := os.ReadDir(packages())
	require.NoError(t, err, "`make package` builds the packages")
	var sums strings.Builder
	files := http.NewServeMux()
	at := "/adam/" + version() + "/"
	for _, entry := range entries {
		content, err := os.ReadFile(filepath.Join(packages(), entry.Name()))
		require.NoError(t, err)
		fmt.Fprintf(&sums, "%x  %s\n", sha256.Sum256(content), entry.Name())
	}
	files.Handle(at, http.StripPrefix(at, http.FileServer(http.Dir(packages()))))
	files.HandleFunc(at+"SHA256SUMS", func(w http.ResponseWriter, _ *http.Request) { _, _ = fmt.Fprint(w, &sums) })

	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	require.NoError(t, err)
	template := &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: host}, DNSNames: []string{host},
		NotBefore: time.Now().Add(-time.Minute), NotAfter: time.Now().Add(time.Hour),
		IsCA: true, BasicConstraintsValid: true, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	require.NoError(t, err)
	trusted := filepath.Join(folder, "dl.pem")
	require.NoError(t, os.WriteFile(trusted, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: der}), 0o600))
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	require.NoError(t, err)
	server := &http.Server{Handler: files, ReadHeaderTimeout: time.Minute, TLSConfig: &tls.Config{
		Certificates: []tls.Certificate{{Certificate: [][]byte{der}, PrivateKey: key}},
	}}
	go func() { _ = server.ServeTLS(listener, "", "") }()
	t.Cleanup(func() { _ = server.Close() })
	return fmt.Sprintf("connect-to = %q\ncacert = %q\n", host+":443:"+listener.Addr().String(), trusted)
}

// source is a git repository that has the last commit of this one as the release, as a URL.
func source(t *testing.T) string {
	t.Helper()
	root, err := filepath.Abs(repository)
	require.NoError(t, err)
	folder := filepath.Join(t.TempDir(), "adam.git")
	for _, arguments := range [][]string{{"clone", "--quiet", "--bare", root, folder}, {"-C", folder, "tag", "--force", version(), "HEAD"}} {
		output, err := exec.Command("git", arguments...).CombinedOutput()
		require.NoError(t, err, "%s", output)
	}
	return "file://" + folder
}
