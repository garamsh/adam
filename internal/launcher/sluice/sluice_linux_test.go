package sluice_test

import (
	"bufio"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/launcher"
	"github.com/garamsh/adam/internal/launcher/sluice"
)

const (
	patience    = 30 * time.Second
	placeholder = "placeholder-0123456789"
	value       = "the-value-of-the-secret"
)

// The hosts that boxes reach. sluice leads nowhere on its own machine, so they are in a network of their
// own, at private addresses.
const (
	hostOne = "one.test:80"
	hostTwo = "two.test:80"
	hostTLS = "example.com:443" // the name in the certificate of httptest
)

const setInside = `set -e
mount --make-rprivate /
printf '10.9.0.2 one.test\n10.9.0.3 two.test\n10.9.0.2 example.com\n' > "$DIR/hosts"
printf 'hosts: files\n' > "$DIR/nsswitch.conf"
mount --bind "$DIR/hosts" /etc/hosts
mount --bind "$DIR/nsswitch.conf" /etc/nsswitch.conf
ip link set lo up
ip link add in type veth peer name out netns "$OUTSIDE"
ip addr add 10.9.0.1/24 dev in
ip link set in up`

const setOutside = `set -e
ip link set lo up
ip addr add 10.9.0.2/24 dev out
ip addr add 10.9.0.3/24 dev out
ip link set out up`

// TestMain runs the tests in a network of their own, with another one beside it that has the hosts.
func TestMain(m *testing.M) {
	code, err := 0, error(nil)
	switch os.Getenv("ADAM_TEST_ROLE") {
	case "":
		err = enter()
	case "inside":
		code, err = runInside(m)
	case "outside":
		err = beOutside()
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "the networks of the test:", err)
		code = 1
	}
	os.Exit(code)
}

// enter runs this program again in namespaces of its own.
func enter() error {
	self, err := os.Executable()
	if err != nil {
		return err
	}
	unshare, err := exec.LookPath("unshare")
	if err != nil {
		return err
	}
	return syscall.Exec(unshare, append([]string{"unshare", "-Urnm", "--", self}, os.Args[1:]...), append(os.Environ(), "ADAM_TEST_ROLE=inside"))
}

func script(content string, env ...string) error {
	cmd := exec.Command("sh", "-c", content)
	cmd.Env = append(os.Environ(), env...)
	if out, err := cmd.CombinedOutput(); err != nil {
		return fmt.Errorf("%w: %s", err, out)
	}
	return nil
}

func runInside(m *testing.M) (code int, err error) {
	folder, err := os.MkdirTemp("", "")
	if err != nil {
		return 0, err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(folder)) }()
	outside := exec.Command("/proc/self/exe")
	outside.Env = append(os.Environ(), "ADAM_TEST_ROLE=outside")
	outside.Stderr = os.Stderr
	outside.SysProcAttr = &syscall.SysProcAttr{Cloneflags: syscall.CLONE_NEWNET, Pdeathsig: syscall.SIGKILL}
	in, err := outside.StdinPipe()
	if err != nil {
		return 0, err
	}
	out, err := outside.StdoutPipe()
	if err != nil {
		return 0, err
	}
	if err := outside.Start(); err != nil {
		return 0, err
	}
	defer func() { _, _ = in.Close(), outside.Wait() }()
	if err := script(setInside, "DIR="+folder, "OUTSIDE="+strconv.Itoa(outside.Process.Pid)); err != nil {
		return 0, err
	}
	if _, err := io.WriteString(in, "linked\n"); err != nil {
		return 0, err
	}
	if _, err := bufio.NewReader(out).ReadString('\n'); err != nil {
		return 0, fmt.Errorf("the hosts: %w", err)
	}
	return m.Run(), nil
}

// beOutside serves the hosts, which answer with the header Authorization that they got.
func beOutside() error {
	in := bufio.NewReader(os.Stdin)
	if _, err := in.ReadString('\n'); err != nil {
		return err
	}
	if err := script(setOutside); err != nil {
		return err
	}
	for _, address := range []string{"10.9.0.2:80", "10.9.0.3:80", "10.9.0.2:443"} {
		s := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { _, _ = io.WriteString(w, r.Header.Get("Authorization")) }))
		l, err := net.Listen("tcp4", address)
		if err != nil {
			return err
		}
		_ = s.Listener.Close()
		s.Listener = l
		if strings.HasSuffix(address, ":443") {
			s.StartTLS()
		} else {
			s.Start()
		}
		defer s.Close()
	}
	fmt.Println("ready")
	_, err := io.Copy(io.Discard, in)
	return err
}

// certificate is that of hostTLS, which httptest has in itself.
func certificate() *x509.Certificate {
	s := httptest.NewTLSServer(nil)
	defer s.Close()
	return s.Certificate()
}

// program is sluice, which trusts the hosts' certificate and writes its number to a file.
func program(t *testing.T, folder string) string {
	t.Helper()
	real := os.Getenv("ADAM_SLUICE")
	require.NotEmpty(t, real, "ADAM_SLUICE is the path of a sluice")
	roots := filepath.Join(folder, "roots.pem")
	content := pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: certificate().Raw})
	require.NoError(t, os.WriteFile(roots, content, 0o600))
	path := filepath.Join(folder, "sluice")
	script := fmt.Sprintf("#!/bin/sh\necho $$ >> %s/pids\nSSL_CERT_FILE=%s exec %s \"$@\"\n", folder, roots, real)
	require.NoError(t, os.WriteFile(path, []byte(script), 0o700))
	return path
}

type fixture struct {
	*sluice.Gateway
	t      *testing.T
	folder string
	config sluice.Config
}

func newFixture(t *testing.T) *fixture {
	t.Helper()
	folder, err := os.MkdirTemp("", "")
	require.NoError(t, err)
	f := &fixture{t: t, folder: folder, config: sluice.Config{
		Program: program(t, folder), Folder: filepath.Join(folder, "s"), Every: 100 * time.Millisecond, Log: slog.Default(),
	}}
	f.open()
	t.Cleanup(func() {
		_, err := f.Serve(context.Background(), nil)
		assert.NoError(t, err)
		f.Close()
		for _, pid := range f.pids() {
			// One that has ended is there until it is waited for.
			assert.Eventually(t, func() bool { return errors.Is(syscall.Kill(pid, 0), syscall.ESRCH) }, patience, 5*time.Millisecond, "a sluice is left")
		}
		assert.NoError(t, os.RemoveAll(folder))
	})
	return f
}

func (f *fixture) open() {
	f.t.Helper()
	g, err := sluice.New(f.config)
	require.NoError(f.t, err)
	f.Gateway = g
}

// pids are those of all sluices that were started.
func (f *fixture) pids() []int {
	content, err := os.ReadFile(filepath.Join(f.folder, "pids"))
	require.NoError(f.t, err)
	var out []int
	for _, line := range strings.Fields(string(content)) {
		pid, err := strconv.Atoi(line)
		require.NoError(f.t, err)
		out = append(out, pid)
	}
	return out
}

func (f *fixture) serve(doors ...launcher.Door) map[string]launcher.Opening {
	f.t.Helper()
	out, err := f.Serve(f.t.Context(), doors)
	require.NoError(f.t, err)
	return out
}

// tunnel asks a door for a connection and returns it with the status of the answer.
func tunnel(opening launcher.Opening, to string) (net.Conn, int, error) {
	conn, err := net.DialTimeout("unix", filepath.Join(opening.Folder, opening.Socket), time.Second)
	if err != nil {
		return nil, 0, err
	}
	if err := conn.SetDeadline(time.Now().Add(10 * time.Second)); err != nil {
		return conn, 0, err
	}
	if _, err := fmt.Fprintf(conn, "CONNECT %s HTTP/1.1\r\nHost: %s\r\n\r\n", to, to); err != nil {
		return conn, 0, err
	}
	answer, err := http.ReadResponse(bufio.NewReader(conn), nil)
	if err != nil {
		return conn, 0, err
	}
	return conn, answer.StatusCode, nil
}

func status(opening launcher.Opening, to string) int {
	conn, code, _ := tunnel(opening, to)
	if conn != nil {
		_ = conn.Close()
	}
	return code
}

func TestGateway_ADoorLeadsToItsOwnHostsAlone(t *testing.T) {
	t.Parallel()
	f := newFixture(t)
	doors := f.serve(launcher.Door{Box: "one", Hosts: []string{hostOne}}, launcher.Door{Box: "two", Hosts: []string{hostTwo}})
	require.NotEqual(t, doors["one"].Folder, doors["two"].Folder)
	assert.Equal(t, http.StatusOK, status(doors["one"], hostOne))
	assert.Equal(t, http.StatusOK, status(doors["two"], hostTwo))
	assert.NotEqual(t, http.StatusOK, status(doors["one"], hostTwo))
	assert.NotEqual(t, http.StatusOK, status(doors["two"], hostOne))
	for _, opening := range doors {
		entries, err := os.ReadDir(opening.Folder)
		require.NoError(t, err)
		require.Len(t, entries, 1, "a box sees its socket and nothing else")
	}

	// A connection of a box outlives a change of the table for another one.
	conn, code, err := tunnel(doors["one"], hostOne)
	require.NoError(t, err)
	defer conn.Close()
	require.Equal(t, http.StatusOK, code)
	again := f.serve(launcher.Door{Box: "one", Hosts: []string{hostOne}})
	assert.Equal(t, doors["one"], again["one"])
	assert.NoDirExists(t, doors["two"].Folder)
	_, err = io.WriteString(conn, "GET / HTTP/1.1\r\nHost: one\r\nAuthorization: still\r\n\r\n")
	require.NoError(t, err)
	answer, err := http.ReadResponse(bufio.NewReader(conn), nil)
	require.NoError(t, err)
	body, err := io.ReadAll(answer.Body)
	require.NoError(t, err)
	assert.Equal(t, "still", string(body))
}

func TestGateway_ASecretIsPutInOutsideTheBox(t *testing.T) {
	t.Parallel()
	f := newFixture(t)
	secret := launcher.Secret{Name: "token", Hosts: []string{hostTLS}, Placeholder: placeholder, Value: []byte(value)}
	doors := f.serve(launcher.Door{Box: "one", Hosts: []string{hostTLS}, Secrets: []launcher.Secret{secret}}, launcher.Door{Box: "two", Hosts: []string{hostTLS}})
	require.NotContains(t, string(doors["one"].CA), "PRIVATE")
	assert.Empty(t, doors["two"].CA)

	ask := func(opening launcher.Opening, trust *x509.CertPool) (string, error) {
		conn, code, err := tunnel(opening, hostTLS)
		if err != nil {
			return "", err
		}
		defer conn.Close()
		if code != http.StatusOK {
			return "", fmt.Errorf("status %d", code)
		}
		inside := tls.Client(conn, &tls.Config{RootCAs: trust, ServerName: "example.com"})
		if _, err := fmt.Fprintf(inside, "GET / HTTP/1.1\r\nHost: %s\r\nAuthorization: Bearer %s\r\nConnection: close\r\n\r\n", hostTLS, placeholder); err != nil {
			return "", err
		}
		answer, err := http.ReadResponse(bufio.NewReader(inside), nil)
		if err != nil {
			return "", err
		}
		body, err := io.ReadAll(answer.Body)
		return string(body), err
	}
	trust := x509.NewCertPool()
	require.True(t, trust.AppendCertsFromPEM(doors["one"].CA))
	got, err := ask(doors["one"], trust)
	require.NoError(t, err)
	assert.Equal(t, "Bearer "+value, got)
	// The box beside it has the same host and the placeholder, and not the secret.
	direct := x509.NewCertPool()
	direct.AddCert(certificate())
	got, err = ask(doors["two"], direct)
	require.NoError(t, err)
	assert.Equal(t, "Bearer "+placeholder, got)

	// Neither the files that sluice has nor its command line hold the value.
	require.NoError(t, filepath.WalkDir(f.folder, func(path string, entry os.DirEntry, err error) error {
		if err != nil || !entry.Type().IsRegular() {
			return err
		}
		content, err := os.ReadFile(path)
		assert.NotContains(t, string(content), value, path)
		return err
	}))
}

func TestGateway_StartsSluiceAgain(t *testing.T) {
	t.Parallel()
	for name, signal := range map[string]syscall.Signal{"when it ended": syscall.SIGKILL, "when it hangs": syscall.SIGSTOP} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			f := newFixture(t)
			door := f.serve(launcher.Door{Box: "one", Hosts: []string{hostOne}})["one"]
			require.Equal(t, http.StatusOK, status(door, hostOne))
			require.NoError(t, syscall.Kill(f.pids()[0], signal))
			require.Eventually(t, func() bool { return len(f.pids()) > 1 && status(door, hostOne) == http.StatusOK }, patience, 50*time.Millisecond)
		})
	}
}

func TestGateway_ANewOneServesTheSameDoors(t *testing.T) {
	t.Parallel()
	f := newFixture(t)
	door := launcher.Door{Box: "one", Hosts: []string{hostOne}}
	before := f.serve(door)["one"]
	f.Close()
	require.Equal(t, http.StatusOK, status(before, hostOne), "while no launcher runs")
	f.open()
	require.Equal(t, before, f.serve(door)["one"], "the box holds the folder that it was given")
	require.Equal(t, http.StatusOK, status(before, hostOne))
	require.Len(t, f.pids(), 1, "the one of this release goes on, with the connections of the boxes")
	f.serve()
	require.NoDirExists(t, before.Folder)
}

func TestFind(t *testing.T) {
	t.Parallel()
	folder := t.TempDir()
	_, err := sluice.Find(filepath.Join(folder, "adam-launcher"))
	require.ErrorIs(t, err, os.ErrNotExist)
	shell, err := exec.LookPath("sh")
	require.NoError(t, err)
	content, err := os.ReadFile(shell)
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(filepath.Join(folder, "sluice"), content, 0o700))
	path, err := sluice.Find(filepath.Join(folder, "adam-launcher"))
	require.NoError(t, err)
	require.Equal(t, filepath.Join(folder, "sluice"), path)
}
