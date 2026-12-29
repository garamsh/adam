package launcher_test

import (
	"crypto/rand"
	"log/slog"
	"net"
	"os"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/launcher"
	"github.com/garamsh/adam/internal/launcher/sluice"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

func TestBoxes_TheirWayOutIsTheBodysSluice(t *testing.T) {
	t.Parallel()
	program := os.Getenv("ADAM_SLUICE")
	require.NotEmpty(t, program, "ADAM_SLUICE is the path of a sluice, which make fetch-sluice brings")
	const placeholder = "placeholder-0123456789"
	value := rand.Text()
	folder := folderOfBody(t, filepath.Join(shortFolder(t), "bodies"), "one")
	newSluice := func() *sluice.Gateway {
		g, err := sluice.New(sluice.Config{Program: program, Folder: filepath.Join(folder, "sluice"), Log: slog.Default()})
		require.NoError(t, err)
		t.Cleanup(g.Close)
		return g
	}
	b := bodyIn(t, folder, func(c *launcher.Config) {
		c.Gateway, c.Secrets = newSluice(), map[string][]byte{"code-host": []byte(value)}
	})
	hosts := []string{"code.invalid:443"}
	hands := b.hands(func(r *corev1alpha1.Box) {
		r.Hosts = hosts
		r.Secrets = []*corev1alpha1.Secret{{Name: "code-host", Hosts: hosts, Placeholder: placeholder}}
	})
	// The answer to a host that the box may not reach comes from sluice itself, and no network is needed.
	const ask = `exec 3<>/dev/tcp/127.0.0.1/3128; printf 'CONNECT other.invalid:443 HTTP/1.1\r\nHost: other.invalid:443\r\n\r\n' >&3; head -n 1 <&3`
	require.Contains(t, b.command(ask), "403")

	seen := b.command("env; cat /proc/[0-9]*/environ | tr '\\0' '\\n'; find /run /etc /home /work /tmp -type f ! -name supervisor -exec cat {} + 2>/dev/null; ls -R /run/adam")
	assert.Contains(t, seen, placeholder)
	assert.Contains(t, seen, "BEGIN CERTIFICATE")
	assert.NotContains(t, seen, "PRIVATE KEY")
	assert.NotContains(t, seen, value)
	assert.Empty(t, everyFile(t, folder, value), "on the disk")

	// A command that runs keeps its door while no launcher runs, and with the next one.
	waits := named("waits", 1)
	_, err := b.OpenBox(opening(waits, "until test -e /work/go; do sleep 0.05; done; "+ask))
	require.NoError(t, err)
	b.awaitRunning(waits)
	b.shut()
	b.config.Gateway = newSluice()
	b.open()
	require.NoError(t, os.WriteFile(filepath.Join(b.work, "go"), nil, 0o600))
	require.NotNil(t, b.await(waits).GetEnded())
	require.Contains(t, b.output(waits), "403")

	// It goes on with the plugin when the launcher ends, and ends with the launcher when nothing runs.
	control := filepath.Join(folder, "sluice", "control.sock")
	b.shut()
	conn, err := net.Dial("unix", control)
	require.NoError(t, err)
	require.NoError(t, conn.Close())
	b.open()
	b.EndPlugin(&launcherv1alpha1.EndPlugin{Plugin: hands.name, Instance: hands.instance})
	b.shut()
	_, err = net.Dial("unix", control)
	require.Error(t, err)
}

func TestBoxes_OfTwoBodiesHaveNothingOfEachOthersSluice(t *testing.T) {
	t.Parallel()
	program := os.Getenv("ADAM_SLUICE")
	require.NotEmpty(t, program, "ADAM_SLUICE is the path of a sluice, which make fetch-sluice brings")
	bodies := filepath.Join(shortFolder(t), "bodies")
	const (
		placeholder = "placeholder-0123456789"
		ask         = `exec 3<>/dev/tcp/127.0.0.1/3128; printf 'CONNECT other.invalid:443 HTTP/1.1\r\nHost: other.invalid:443\r\n\r\n' >&3; head -n 1 <&3`
	)
	type side struct {
		*body
		hands   *running
		value   string
		control string
	}
	start := func(name string) side {
		folder, value := folderOfBody(t, bodies, name), rand.Text()
		g, err := sluice.New(sluice.Config{Program: program, Folder: filepath.Join(folder, "sluice"), Log: slog.Default()})
		require.NoError(t, err)
		t.Cleanup(g.Close)
		b := bodyIn(t, folder, func(c *launcher.Config) {
			c.Gateway, c.Secrets = g, map[string][]byte{"code-host": []byte(value)}
		})
		// Both name the same host, secret and placeholder.
		hosts := []string{"code.invalid:443"}
		hands := b.hands(func(r *corev1alpha1.Box) {
			r.Hosts = hosts
			r.Secrets = []*corev1alpha1.Secret{{Name: "code-host", Hosts: hosts, Placeholder: placeholder}}
		})
		return side{b, hands, value, filepath.Join(folder, "sluice", "control.sock")}
	}
	one, two := start("one"), start("two")

	for _, s := range []struct{ of, other side }{{one, two}, {two, one}} {
		require.Contains(t, s.of.command(ask), "403")
		assert.NotEqual(t, s.other.command("cat /run/adam/ca.pem"), s.of.command("cat /run/adam/ca.pem"), "the CA")
		reached := s.of.command("for f in " + s.of.control + " " + s.other.control + "; do test -e $f && echo $f; done; ls -d " + s.other.folder + " 2>&1; true")
		assert.NotContains(t, reached, "control.sock", "a box reaches what changes the table of boxes")
		assert.Empty(t, everyFile(t, s.of.folder, s.other.value), "the other's secret on the disk")
	}

	// The end of one body takes its own sluice and boxes away, and none of the other's.
	two.end(two.hands, 0)
	two.shut()
	_, err := net.Dial("unix", two.control)
	require.Error(t, err)
	require.Contains(t, one.command(ask), "403")
}
