package sluice_test

import (
	"bufio"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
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
	"regexp"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/garamsh/sluice/egressapi"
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
	case "release":
		err = beRelease(os.Getenv("ADAM_TEST_VERSION"), os.Args[1:])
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

// beRelease is a sluice that says its version and does nothing else.
func beRelease(version string, args []string) error {
	after := func(flag string) string { return args[slices.Index(args, flag)+1] }
	l, err := net.Listen("unix", after("--control"))
	if err != nil {
		return err
	}
	return http.Serve(l, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != egressapi.HealthPath {
			http.Error(w, "it does nothing", http.StatusNotImplemented)
			return
		}
		_ = json.NewEncoder(w).Encode(egressapi.Health{Version: version, Instance: after("--instance")})
	}))
}

// certificate is that of hostTLS, which httptest has in itself.
func certificate() *x509.Certificate {
	s := httptest.NewTLSServer(nil)
	defer s.Close()
	return s.Certificate()
}

// writeProgram writes a file that is run next. No other process is started meanwhile: it would hold the
// file open for writing for a moment, and Linux runs no such file.
func writeProgram(path string, content []byte) error {
	syscall.ForkLock.RLock()
	defer syscall.ForkLock.RUnlock()
	return os.WriteFile(path, content, 0o700)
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
	require.NoError(t, writeProgram(path, []byte(script)))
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
	log, err := os.Create(filepath.Join(folder, "launcher.log"))
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, log.Close()) })
	f := &fixture{t: t, folder: folder, config: sluice.Config{
		Program: program(t, folder), Folder: filepath.Join(folder, "s"), Every: 100 * time.Millisecond, Log: slog.New(slog.NewTextHandler(log, nil)),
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

// said is what the launcher's log has.
func (f *fixture) said() string {
	content, err := os.ReadFile(filepath.Join(f.folder, "launcher.log"))
	require.NoError(f.t, err)
	return string(content)
}

// replace has the next sluice be a script, and returns what puts the real one back.
func (f *fixture) replace(content string) (back func()) {
	f.t.Helper()
	put := func(content []byte) {
		// A program that is being started cannot be written.
		path := f.config.Program + ".new"
		require.NoError(f.t, writeProgram(path, content))
		require.NoError(f.t, os.Rename(path, f.config.Program))
	}
	before, err := os.ReadFile(f.config.Program)
	require.NoError(f.t, err)
	put([]byte("#!/bin/sh\necho $$ >> " + f.folder + "/pids\n" + content + "\n"))
	return func() { put(before) }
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
	doors := f.serve(launcher.Door{Box: "one", Hosts: []string{hostOne}, PrivateHosts: []string{hostOne}}, launcher.Door{Box: "two", Hosts: []string{hostTwo}, PrivateHosts: []string{hostTwo}})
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
	again := f.serve(launcher.Door{Box: "one", Hosts: []string{hostOne}, PrivateHosts: []string{hostOne}})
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

func TestGateway_APrivateAddressIsOpenOnlyToAHostSaidToBeThere(t *testing.T) {
	t.Parallel()
	f := newFixture(t)
	// Both names lead to a private address, as that of a public service does when who holds its DNS wants it to.
	doors := f.serve(
		launcher.Door{Box: "public", Hosts: []string{hostOne, "*.test:80"}},
		launcher.Door{Box: "one of two", Hosts: []string{hostOne, hostTwo}, PrivateHosts: []string{hostTwo}},
	)
	assert.NotEqual(t, http.StatusOK, status(doors["public"], hostOne))
	assert.NotEqual(t, http.StatusOK, status(doors["public"], hostTwo))
	assert.NotEqual(t, http.StatusOK, status(doors["one of two"], hostOne))
	assert.Equal(t, http.StatusOK, status(doors["one of two"], hostTwo))

	// The mark can be taken back.
	doors = f.serve(launcher.Door{Box: "one of two", Hosts: []string{hostOne, hostTwo}})
	assert.NotEqual(t, http.StatusOK, status(doors["one of two"], hostTwo))
}

func TestGateway_ASecretIsPutInOutsideTheBox(t *testing.T) {
	t.Parallel()
	f := newFixture(t)
	secret := launcher.Secret{Name: "token", Hosts: []string{hostTLS}, Placeholder: placeholder, Value: []byte(value)}
	doors := f.serve(launcher.Door{Box: "one", Hosts: []string{hostTLS}, PrivateHosts: []string{hostTLS}, Secrets: []launcher.Secret{secret}}, launcher.Door{Box: "two", Hosts: []string{hostTLS}, PrivateHosts: []string{hostTLS}})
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
			door := f.serve(launcher.Door{Box: "one", Hosts: []string{hostOne}, PrivateHosts: []string{hostOne}})["one"]
			require.Equal(t, http.StatusOK, status(door, hostOne))
			require.NoError(t, syscall.Kill(f.pids()[0], signal))
			require.Eventually(t, func() bool { return len(f.pids()) > 1 && status(door, hostOne) == http.StatusOK }, patience, 50*time.Millisecond)
		})
	}
}

// It is not parallel, since it measures the processor time of all of them.
func TestGateway_RestsWhenSluiceEndedAndNoBoxNeedsIt(t *testing.T) {
	f := newFixture(t)
	_, err := f.Serve(t.Context(), []launcher.Door{{Box: "one", Hosts: []string{"no host"}}})
	require.Error(t, err)
	require.NoError(t, syscall.Kill(f.pids()[0], syscall.SIGKILL))
	require.Eventually(t, func() bool { return strings.Contains(f.said(), "no box needs it") }, patience, 5*time.Millisecond)
	assert.Contains(t, f.said(), "signal: killed")
	used := func() time.Duration {
		var usage syscall.Rusage
		require.NoError(t, syscall.Getrusage(syscall.RUSAGE_SELF, &usage))
		return time.Duration(usage.Utime.Nano() + usage.Stime.Nano())
	}
	before := used()
	time.Sleep(time.Second)
	assert.Less(t, used()-before, 300*time.Millisecond)
	assert.Equal(t, 1, strings.Count(f.said(), "no box needs it"))
	assert.Len(t, f.pids(), 1)
	door := f.serve(launcher.Door{Box: "one", Hosts: []string{hostOne}, PrivateHosts: []string{hostOne}})["one"]
	assert.Equal(t, http.StatusOK, status(door, hostOne))
}

func TestGateway_WaitsLongerForASluiceThatDoesNotStay(t *testing.T) {
	t.Parallel()
	f := newFixture(t)
	door := f.serve(launcher.Door{Box: "one", Hosts: []string{hostOne}, PrivateHosts: []string{hostOne}})["one"]
	back := f.replace("echo the disk is broken >&2; exit 7")
	require.NoError(t, syscall.Kill(f.pids()[0], syscall.SIGKILL))
	killed := time.Now()
	// Each failed try says how long the next one waits. Four are awaited, however long they take, and not
	// counted in a time, of which a slow machine makes fewer.
	next := regexp.MustCompile(`"next try in"=(\S+)`)
	var tries [][]string
	require.Eventually(t, func() bool {
		tries = next.FindAllStringSubmatch(f.said(), -1)
		return len(tries) >= 4
	}, patience, 10*time.Millisecond)
	var pauses []string
	for _, try := range tries[:4] {
		pauses = append(pauses, try[1])
	}
	assert.Equal(t, []string{"100ms", "200ms", "400ms", "800ms"}, pauses)
	// And they are waited: the fourth comes after the first three, which a slow machine only makes longer.
	assert.GreaterOrEqual(t, time.Since(killed), 700*time.Millisecond)
	assert.Contains(t, f.said(), "signal: killed")
	assert.Contains(t, f.said(), "exit status 7")
	assert.Contains(t, f.said(), "the disk is broken")
	back()
	require.Eventually(t, func() bool { return status(door, hostOne) == http.StatusOK }, patience, 50*time.Millisecond)
}

func TestGateway_RefusesASluiceThatIsTooOld(t *testing.T) {
	t.Parallel()
	self, err := os.Executable()
	require.NoError(t, err)
	says := func(version string) string {
		return fmt.Sprintf("ADAM_TEST_ROLE=release ADAM_TEST_VERSION=%s exec %s \"$@\"", version, self)
	}
	const tooOld = "too old: the launcher needs"
	for name, c := range map[string]struct {
		program string
		old     bool
	}{
		"one that says so":              {says("v0.1.0-dev.9"), true},
		"one that knows no flag for it": {"echo 'flag provided but not defined: -replace' >&2; echo Usage: >&2; exit 2", true},
		"the first that will do":        {says("v0.1.0-dev.11"), false},
		"a later one":                   {says("v0.2.0"), false},
		"one that is no release":        {says("''"), false},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			f := newFixture(t)
			back := f.replace(c.program)
			defer back()
			_, err := f.Serve(t.Context(), []launcher.Door{{Box: "one", Hosts: []string{hostOne}}})
			require.Error(t, err)
			if c.old {
				require.ErrorContains(t, err, tooOld)
				require.ErrorContains(t, err, f.config.Program)
				return
			}
			require.NotContains(t, err.Error(), tooOld)
			require.ErrorContains(t, err, "the keys of sluice", "it got past its version")
		})
	}
}

func TestNew_MakesNoBody(t *testing.T) {
	t.Parallel()
	above, err := os.MkdirTemp("", "") // short enough for the path of a socket
	require.NoError(t, err)
	defer os.RemoveAll(above)
	body := filepath.Join(above, "mistyped")
	g, err := sluice.New(sluice.Config{Program: "/bin/false", Folder: filepath.Join(body, "sluice"), Log: slog.Default()})
	require.NoError(t, err)
	defer g.Close()
	_, err = g.Serve(t.Context(), nil)
	require.NoError(t, err)
	_, err = g.Serve(t.Context(), []launcher.Door{{Box: "one", Hosts: []string{hostOne}}})
	require.ErrorIs(t, err, os.ErrNotExist)
	require.NoDirExists(t, body)
}

func TestGateway_ANewOneServesTheSameDoors(t *testing.T) {
	t.Parallel()
	f := newFixture(t)
	door := launcher.Door{Box: "one", Hosts: []string{hostOne}, PrivateHosts: []string{hostOne}}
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
