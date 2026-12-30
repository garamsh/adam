package launcher_test

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher"
	"github.com/garamsh/adam/internal/launcher/box"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

func withFolder(source, target string, writable bool) func(*launcherv1alpha1.StartPlugin) {
	return func(s *launcherv1alpha1.StartPlugin) {
		s.Box.Folders = append(s.Box.Folders, &corev1alpha1.Folder{Source: source, Target: target, Writable: writable})
	}
}

func TestPlugin_ReachesNoFileButItsOwn(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	mine, others := t.TempDir(), t.TempDir()
	for _, path := range []string{filepath.Join(mine, "f"), filepath.Join(others, "f"), filepath.Join(b.folder, "core.sock"), filepath.Join(b.folder, "store")} {
		require.NoError(t, os.WriteFile(path, []byte("content"), 0o600))
	}
	one := b.plugin("one", withFolder(mine, "/data", true))
	other := b.plugin("other", withFolder(others, "/data", true))
	require.Equal(t, "", other.shell("echo x > /tmp/of-other; echo x > /dev/shm/of-other"))

	assert.Equal(t, "content", one.shell("cat /data/f"), "the control: its own is there")
	for _, path := range []string{
		filepath.Join(mine, "f"), filepath.Join(others, "f"), others, b.folder, filepath.Dir(b.folder), filepath.Join(b.folder, "core.sock"),
		filepath.Join(b.folder, "store"), "/tmp/of-other", "/dev/shm/of-other", "/run/adam/boxes", "/run/adam/outputs", "/run/adam/gateway",
	} {
		assert.Equal(t, "", one.shell("ls -d '"+path+"' 2>/dev/null"), path)
	}
	// By another name too: nothing in the box, wherever it is, is a file of the other or of the body.
	for _, folder := range []string{others, b.folder} {
		info, err := os.Stat(folder)
		require.NoError(t, err)
		id, err := os.ReadDir(folder)
		require.NoError(t, err)
		require.NotEmpty(t, id, info)
		for _, entry := range id {
			info, err := entry.Info()
			require.NoError(t, err)
			stat := unix.Stat_t{}
			require.NoError(t, unix.Stat(filepath.Join(folder, entry.Name()), &stat))
			found := one.shell("find / -xdev -path /usr -prune -o -path /proc -prune -o -inum " + strconv.FormatUint(stat.Ino, 10) + " -samefile / -print 2>/dev/null")
			assert.Empty(t, found, info.Name())
		}
	}
}

func TestPlugin_ReachesNoProcessOfTheMachine(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	one, other := b.plugin("one"), b.plugin("other")
	require.NotNil(t, other)
	// The test is the core here.
	pid := strconv.Itoa(os.Getpid())
	require.DirExists(t, "/proc/"+pid, "the control: outside a box it is there")
	assert.Equal(t, "", one.shell("for s in 0 15 9; do kill -$s "+pid+" 2>/dev/null && echo signalled; done; true"))
	// The supervisor, the plugin, and the shell with what it runs.
	assert.Equal(t, "2", strings.TrimSpace(one.shell("n=0; for p in /proc/[0-9]*; do [ $p != /proc/$$ ] && n=$((n+1)); done; echo $n")))
	assert.Equal(t, "refused", one.do(task{Dial: []string{"unix", filepath.Join(b.folder, "core.sock")}}))
	// The first process of a box cannot be stopped, not even by itself, so that is the supervisor.
	assert.NotEqual(t, "1", strings.TrimSpace(one.shell("echo $PPID")))
	assert.Len(t, b.Plugins(), 2)
}

func TestPlugin_ReachesTheNetworkThroughItsDoorAlone(t *testing.T) {
	t.Parallel()
	g := newGateway(t)
	b := newBody(t, func(c *launcher.Config) { c.Gateway = g })
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	require.NoError(t, err)
	defer listener.Close()
	abstract := "@adam-launcher-test-" + strconv.Itoa(os.Getpid())
	unixListener, err := net.Listen("unix", abstract)
	require.NoError(t, err)
	defer unixListener.Close()

	hosts := func(s *launcherv1alpha1.StartPlugin) { s.Box.Hosts = []string{"api.example.com:443"} }
	open, shut, second := b.plugin("open", hosts), b.plugin("shut"), b.plugin("second", hosts)
	for _, p := range []*running{open, shut} {
		for _, to := range [][]string{{"tcp", listener.Addr().String()}, {"unix", abstract}} {
			conn, err := net.Dial(to[0], to[1])
			require.NoError(t, err, "the control: outside a box it is reached")
			_ = conn.Close()
			assert.Equal(t, "refused", p.do(task{Dial: to}), "%s %s", p.name, to)
		}
		assert.Equal(t, "lo", strings.TrimSpace(p.shell("ls /sys/class/net 2>/dev/null || awk -F: 'NR>2{print $1}' /proc/net/dev | tr -d ' '")))
	}
	assert.Equal(t, "connected", open.do(task{Dial: []string{"unix", "/run/adam/gateway/s"}}))
	assert.Equal(t, "refused", shut.do(task{Dial: []string{"unix", "/run/adam/gateway/s"}}))
	assert.Equal(t, "connected", second.do(task{Dial: []string{"unix", "/run/adam/gateway/s"}}))
	// Each has the door that was made for it and sees no other.
	assert.Equal(t, "s", strings.TrimSpace(open.shell("ls /run/adam/gateway")))
	for name, p := range map[string]*running{"plugin-open": open, "plugin-second": second} {
		assert.Contains(t, p.shell("grep /run/adam/gateway /proc/self/mountinfo"), "/"+name+" ")
	}
}

func TestPlugin_EnvironmentIsExactlyWhatIsWrittenDown(t *testing.T) {
	t.Setenv("ADAM_TEST_KEY", "value-in-the-environment-of-the-launcher")
	secret := []byte("value-of-the-secret")
	g := newGateway(t)
	b := newBody(t, func(c *launcher.Config) { c.Gateway, c.Secrets = g, map[string][]byte{"code-host": secret} })
	const environ = `tr '\0' '\n' < /proc/$PPID/environ | sort`
	plain := []string{"HOME=/tmp", "LANG=C.UTF-8", "LOGNAME=agent", "PATH=/usr/local/bin:/usr/bin:/bin", "TMPDIR=/tmp", "USER=agent"}
	trust := []string{
		"CURL_CA_BUNDLE=/run/adam/ca.pem", "GIT_SSL_CAINFO=/run/adam/ca.pem", "NODE_EXTRA_CA_CERTS=/run/adam/ca.pem",
		"REQUESTS_CA_BUNDLE=/run/adam/ca.pem", "SSL_CERT_FILE=/run/adam/ca.pem",
	}
	rules := func(r *corev1alpha1.Box) {
		r.Hosts = []string{"code.example.com:443"}
		r.Secrets = []*corev1alpha1.Secret{{Name: "code-host", Hosts: r.Hosts, Placeholder: "placeholder-0123456789"}}
	}
	lines := func(s string) []string { return strings.Split(strings.TrimSpace(s), "\n") }
	assert.ElementsMatch(t, plain, lines(b.plugin("plain").shell(environ)))
	assert.ElementsMatch(t, append(plain, trust...), lines(b.plugin("trusting", func(s *launcherv1alpha1.StartPlugin) { rules(s.Box) }).shell(environ)))

	assert.ElementsMatch(t, plain, lines(b.plugin("nowhere", func(s *launcherv1alpha1.StartPlugin) {
		s.Box.Secrets = []*corev1alpha1.Secret{{Name: "code-host", Placeholder: "placeholder-0123456789"}}
	}).shell(environ)), "a secret for no host needs no CA")

	hands := b.hands()
	command := []string{
		"HOME=/home/agent", "LANG=C.UTF-8", "LOGNAME=agent", "PATH=/usr/local/bin:/usr/bin:/bin", "SHELL=/bin/sh", "TERM=dumb", "TMPDIR=/tmp", "USER=agent",
	}
	const own = `tr '\0' '\n' < /proc/$$/environ | sort`
	assert.ElementsMatch(t, command, lines(b.command(own)))
	assert.ElementsMatch(t, append(command[1:], "HOME=/work", "MORE=1"), lines(b.command(own, func(o *launcherv1alpha1.OpenBox) {
		o.Environment = map[string]string{"HOME": "/work", "MORE": "1"}
	})), "the action's own wins")
	b.end(hands, 0)

	b.hands(rules)
	proxy := []string{"NO_PROXY=localhost,127.0.0.1,::1", "no_proxy=localhost,127.0.0.1,::1", "ADAM_SECRET_CODE_HOST=placeholder-0123456789"}
	for _, name := range []string{"HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"} {
		proxy = append(proxy, name+"=http://127.0.0.1:3128", strings.ToLower(name)+"=http://127.0.0.1:3128")
	}
	assert.ElementsMatch(t, append(append(command, trust...), proxy...), lines(b.command(own)))
}

func TestPlugin_InheritsWhatIsNamedForIt(t *testing.T) {
	t.Parallel()
	b := newBody(t, func(c *launcher.Config) { c.Secrets = map[string][]byte{"model": []byte("the-key")} })
	p := b.plugin("one")
	assert.Equal(t, "0 1 2 3 4 5 6", p.do(task{Inherited: true}))
	assert.Equal(t, filepath.Base("/dev/null"), filepath.Base(strings.TrimSpace(p.shell("readlink /proc/$PPID/fd/0"))))
	assert.Contains(t, p.shell("readlink /proc/$PPID/fd/5"), "memfd")
	// Reading a pipe that somebody could still write to would fail here.
	assert.Equal(t, "0", strings.TrimSpace(p.shell("test -p /proc/$PPID/fd/6 && dd if=/proc/$PPID/fd/6 iflag=nonblock status=none | wc -c")), "without a key there is an empty pipe")
}

// everyFile reports the files in a folder that hold a value.
func everyFile(t *testing.T, folder, value string) []string {
	t.Helper()
	var found []string
	require.NoError(t, filepath.WalkDir(folder, func(path string, d os.DirEntry, err error) error {
		if err != nil || !d.Type().IsRegular() {
			return err
		}
		b, err := os.ReadFile(path)
		if strings.Contains(string(b), value) {
			found = append(found, path)
		}
		return err
	}))
	return found
}

func TestPlugin_TheKeyIsInItsBrainAlone(t *testing.T) {
	t.Parallel()
	// Made here, since the program of the plugins, which holds the text of this test, is on the disk too.
	key := rand.Text()
	b := newBody(t, func(c *launcher.Config) { c.Secrets = map[string][]byte{"model": []byte(key)} })
	brain := b.plugin("brain", func(s *launcherv1alpha1.StartPlugin) {
		s.Key, s.Info = "model", &pluginv1alpha1.StartInfo{Role: &pluginv1alpha1.StartInfo_Brain{Brain: &pluginv1alpha1.BrainSettings{}}}
	})
	other := b.plugin("other")
	b.hands()
	assert.Equal(t, key, brain.do(task{ReadFD: 6}))
	assert.Contains(t, brain.do(task{ReadFD: 7}), "error", "there is no other")
	for _, seen := range []string{
		other.shell("cat /proc/[0-9]*/environ /proc/[0-9]*/cmdline | tr '\\0' '\\n'; timeout 1 cat <&6"),
		b.command("cat /proc/[0-9]*/environ /proc/[0-9]*/cmdline | tr '\\0' '\\n'; timeout 1 cat <&6; cat /run/adam/* 2>/dev/null; env"),
	} {
		assert.NotContains(t, seen, key)
	}
	assert.Empty(t, everyFile(t, b.folder, key), "on the disk")
	// Nor on a command line, which every program of the person can read.
	lines, err := filepath.Glob("/proc/[0-9]*/cmdline")
	require.NoError(t, err)
	for _, line := range lines {
		content, _ := os.ReadFile(line)
		assert.NotContains(t, string(content), key, line)
	}
}

func TestPlugin_ABrainWithAKeyAndAUnitOutsideAreNeverOnOneMachine(t *testing.T) {
	t.Parallel()
	bodies := filepath.Join(shortFolder(t), "bodies")
	secrets := func(c *launcher.Config) { c.Secrets = map[string][]byte{"model": []byte("the-key")} }
	one, two := bodyIn(t, folderOfBody(t, bodies, "one"), secrets), bodyIn(t, folderOfBody(t, bodies, "two"), secrets)
	withKey := func(s *launcherv1alpha1.StartPlugin) {
		s.Key, s.Info = "model", &pluginv1alpha1.StartInfo{Role: &pluginv1alpha1.StartInfo_Brain{Brain: &pluginv1alpha1.BrainSettings{}}}
	}
	here := pluginv1alpha1.Reach_REACH_THIS_MACHINE
	refusedHere := func(b *body) {
		t.Helper()
		lock, err := b.CheckUnit(here)
		require.ErrorContains(t, err, "holds a key")
		require.Nil(t, lock)
	}

	for _, b := range []*body{one, two} {
		// The unit was there first.
		lock, err := one.CheckUnit(here)
		require.NoError(t, err)
		_, err = b.try("brain", withKey)
		require.ErrorContains(t, err, "outside a box")
		b.end(b.plugin("brain"), 0)
		// Also when the launcher that allowed it is started anew.
		one.shut()
		_, err = two.try("brain", withKey)
		require.ErrorContains(t, err, "outside a box")
		one.open()
		_, err = b.try("brain", withKey)
		require.ErrorContains(t, err, "outside a box")
		giveUp(t, lock)

		// The brain was there first.
		brain := b.plugin("brain", withKey)
		refusedHere(one)
		_, err = one.CheckUnit(pluginv1alpha1.Reach_REACH_UNSPECIFIED)
		require.Error(t, err)
		for _, reach := range []pluginv1alpha1.Reach{pluginv1alpha1.Reach_REACH_IN_BOX, pluginv1alpha1.Reach_REACH_ELSEWHERE} {
			lock, err := one.CheckUnit(reach)
			require.NoError(t, err, "the control")
			require.Nil(t, lock)
		}
		// Also when the launcher of the brain is started anew.
		b.shut()
		if b == one {
			refusedHere(two)
		} else {
			refusedHere(one)
		}
		b.open()
		b.end(brain, 0)
		lock, err = one.CheckUnit(here)
		require.NoError(t, err, "the brain is gone")
		giveUp(t, lock)
	}
}

// awaitWaiting returns when something waits for the lock of the file.
func awaitWaiting(t *testing.T, path string) {
	t.Helper()
	info, err := os.Stat(path)
	require.NoError(t, err)
	inode := fmt.Sprintf(":%d ", info.Sys().(*syscall.Stat_t).Ino)
	require.Eventually(t, func() bool {
		locks, err := os.ReadFile("/proc/locks")
		return err == nil && slices.ContainsFunc(strings.Split(string(locks), "\n"), func(line string) bool {
			return strings.Contains(line, "-> FLOCK") && strings.Contains(line, inode)
		})
	}, patience, 5*time.Millisecond, "nothing waits for %s", path)
}

func TestPlugin_AUnitIsCheckedOnlyOnceABrainThatStartsHasItsLock(t *testing.T) {
	t.Parallel()
	bodies := filepath.Join(shortFolder(t), "bodies")
	one := bodyIn(t, folderOfBody(t, bodies, "one"), func(c *launcher.Config) {
		c.Secrets = map[string][]byte{"model": []byte("the-key")}
	})
	two := bodyIn(t, folderOfBody(t, bodies, "two"))
	// Holds the start of the brain where it has seen no unit and does not have its lock yet.
	keys, err := os.OpenFile(filepath.Join(bodies, ".machine", "keys"), os.O_CREATE|os.O_RDWR, 0o600)
	require.NoError(t, err)
	t.Cleanup(func() { _ = keys.Close() })
	require.NoError(t, unix.Flock(int(keys.Fd()), unix.LOCK_EX|unix.LOCK_NB))

	started := make(chan error, 1)
	go func() {
		_, err := one.try("brain", func(s *launcherv1alpha1.StartPlugin) {
			s.Key, s.Info = "model", &pluginv1alpha1.StartInfo{Role: &pluginv1alpha1.StartInfo_Brain{Brain: &pluginv1alpha1.BrainSettings{}}}
		})
		started <- err
	}()
	awaitWaiting(t, keys.Name())
	checked := make(chan error, 1)
	go func() {
		_, err := two.CheckUnit(pluginv1alpha1.Reach_REACH_THIS_MACHINE)
		checked <- err
	}()
	awaitWaiting(t, filepath.Join(bodies, ".machine", "guard"))

	giveUp(t, keys)
	require.NoError(t, <-started)
	require.ErrorContains(t, <-checked, "holds a key")
}

// giveUp gives the lock of a unit up as the core does: at once, also when a process that another test is
// starting has the file.
func giveUp(t *testing.T, lock *os.File) {
	t.Helper()
	require.NoError(t, unix.Flock(int(lock.Fd()), unix.LOCK_UN))
	require.NoError(t, lock.Close())
}

// copying is a gateway that opens no door. When it is asked for one it takes a copy of each file of this
// process with the name, as a process that is being started has one.
type copying struct {
	*gateway
	t    *testing.T
	name string
	// copies is how many it took.
	copies int
}

func (c *copying) Serve(_ context.Context, doors []launcher.Door) (map[string]launcher.Opening, error) {
	if len(doors) == 0 {
		return nil, nil
	}
	open, err := os.ReadDir("/proc/self/fd")
	require.NoError(c.t, err)
	// Found first and copied then, since a copy may get a number that is still ahead in the list.
	var found []int
	for _, entry := range open {
		if to, _ := os.Readlink("/proc/self/fd/" + entry.Name()); to != c.name {
			continue
		}
		number, err := strconv.Atoi(entry.Name())
		require.NoError(c.t, err)
		found = append(found, number)
	}
	for _, number := range found {
		copied, err := unix.FcntlInt(uintptr(number), unix.F_DUPFD_CLOEXEC, 0)
		require.NoError(c.t, err)
		c.t.Cleanup(func() { _ = unix.Close(copied) })
	}
	c.copies += len(found)
	return nil, errors.New("no door opens")
}

func TestPlugin_ABrainWithAKeyThatDoesNotStartKeepsNoUnitOut(t *testing.T) {
	t.Parallel()
	bodies := filepath.Join(shortFolder(t), "bodies")
	g := &copying{gateway: newGateway(t), t: t, name: filepath.Join(bodies, ".machine", "keys")}
	b := bodyIn(t, folderOfBody(t, bodies, "one"), func(c *launcher.Config) {
		c.Secrets, c.Gateway = map[string][]byte{"model": []byte("the-key")}, g
	})

	_, err := b.try("brain", func(s *launcherv1alpha1.StartPlugin) {
		s.Key, s.Info = "model", &pluginv1alpha1.StartInfo{Role: &pluginv1alpha1.StartInfo_Brain{Brain: &pluginv1alpha1.BrainSettings{}}}
		s.Box.Hosts = []string{"model.example"}
	})
	require.ErrorContains(t, err, "no door opens")
	require.Equal(t, 1, g.copies)

	lock, err := b.CheckUnit(pluginv1alpha1.Reach_REACH_THIS_MACHINE)
	require.NoError(t, err)
	require.NoError(t, lock.Close())
}

func TestPlugin_IsEndedWithAllItsProcesses(t *testing.T) {
	t.Parallel()
	log, err := os.Create(filepath.Join(t.TempDir(), "log"))
	require.NoError(t, err)
	t.Cleanup(func() { _ = log.Close() })
	b := newBody(t, func(c *launcher.Config) { c.Log = slog.New(slog.NewTextHandler(log, nil)) })
	logged := func() string {
		content, err := os.ReadFile(log.Name())
		require.NoError(t, err)
		return string(content)
	}
	marker := "adam-test-" + strconv.Itoa(os.Getpid()) + "-ended"
	// count is how many processes have the marker, and how many of them are stopped.
	count := func() (all, stopped int) {
		lines, _ := filepath.Glob("/proc/[0-9]*/cmdline")
		for _, line := range lines {
			content, _ := os.ReadFile(line)
			if !strings.Contains(string(content), marker) || strings.HasPrefix(string(content), "bash") {
				continue
			}
			all++
			if stat, _ := os.ReadFile(filepath.Join(filepath.Dir(line), "stat")); strings.Contains(string(stat), ") T ") {
				stopped++
			}
		}
		return all, stopped
	}
	marked := func(s *launcherv1alpha1.StartPlugin) {
		s.Program = &corev1alpha1.Program{Path: s.Program.Path, Digest: s.Program.Digest, Arguments: []string{"plugin", marker}}
	}
	// The plugin and what it left behind in sessions of their own.
	awaitCount := func(t *testing.T, all, stopped int) {
		t.Helper()
		require.Eventually(t, func() bool { a, s := count(); return a == all && s == stopped }, patience, 20*time.Millisecond)
	}
	children := "for i in 1 2 3; do setsid bash -c 'exec -a sleep-" + marker + " sleep 600' >/dev/null 2>&1 & done"
	t.Run("also when all of them are stopped", func(t *testing.T) {
		p := b.plugin("stopped", marked)
		p.shell(children)
		awaitCount(t, 4, 0)
		// It stops itself last, so its answer does not come.
		line := `{"Shell":"pkill -STOP sleep; kill -STOP $PPID"}` + "\n"
		_, err := p.main.WriteString(line)
		require.NoError(t, err)
		awaitCount(t, 4, 4)
		b.end(b.plugin("willing"), patience)
		require.NotContains(t, logged(), "was killed", "the control: one that ends when it is asked to")
		begun := time.Now()
		ended := b.end(p, 300*time.Millisecond)
		assert.Less(t, time.Since(begun), 10*time.Second)
		assert.Equal(t, int32(9), ended.GetEnd().GetSignal())
		assert.Contains(t, logged(), `was killed" plugin=stopped grace=300ms`)
		awaitCount(t, 0, 0)
		assert.Empty(t, b.Plugins())
	})
	t.Run("and one that ends by itself is told", func(t *testing.T) {
		p := b.plugin("crashing", marked)
		p.shell(children)
		awaitCount(t, 4, 0)
		_, err := p.main.WriteString(`{"Shell":"kill -SEGV $PPID; sleep 5"}` + "\n")
		require.NoError(t, err)
		select {
		case ended := <-b.plugins:
			assert.Equal(t, "crashing", ended.GetPlugin())
			assert.Equal(t, p.instance, ended.GetInstance())
			assert.NotNil(t, ended.GetEnd())
			assert.Nil(t, ended.GetEnd().GetLost())
		case <-time.After(patience):
			require.Fail(t, "nobody was told of the end")
		}
		awaitCount(t, 0, 0)
	})
}

func TestPlugin_ANewLauncherTakesUpWhatRuns(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	stays, ends := b.plugin("stays"), b.plugin("ends")
	b.shut()
	require.NoError(t, ends.main.Close())
	require.Equal(t, "still\n", stays.shell("echo still"))
	alive := filepath.Join(b.folder, "launcher", "plugins", "ends", ends.instance, "end")
	require.Eventually(t, func() bool { _, err := os.Stat(alive); return err == nil }, patience, 10*time.Millisecond)
	b.open()
	select {
	case ended := <-b.plugins:
		assert.Equal(t, ends.instance, ended.GetInstance())
		assert.NotNil(t, ended.GetEnd())
		assert.Zero(t, ended.GetEnd().GetExitStatus())
	case <-time.After(patience):
		require.Fail(t, "nobody was told of the end")
	}
	require.Len(t, b.Plugins(), 1)
	assert.Equal(t, stays.instance, b.Plugins()[0].GetInstance())
	_, err := b.try("stays")
	require.ErrorContains(t, err, "still runs")
	b.end(stays, 0)
	assert.Empty(t, b.Plugins())
}

func TestPlugin_IsRefused(t *testing.T) {
	t.Parallel()
	b := newBody(t, func(c *launcher.Config) {
		c.Secrets = map[string][]byte{"model": []byte("the-key"), "code": []byte("value")}
	})
	b.end(b.plugin("control"), 0)
	hosts := []string{"code.example.com:443"}
	secret := &corev1alpha1.Secret{Name: "code", Hosts: hosts, Placeholder: "placeholder-0123456789"}
	inside := &corev1alpha1.Secret{Name: "model", Hosts: hosts, Placeholder: "a-placeholder-0123456789"}
	place := filepath.Dir(itself().GetPath())
	links := t.TempDir()
	require.NoError(t, os.Symlink(b.folder, filepath.Join(links, "body")))
	require.NoError(t, os.Symlink("body", filepath.Join(links, "link")))
	commandsWith := func(change func(*corev1alpha1.Box)) func(*launcherv1alpha1.StartPlugin) { return b.commands(change) }
	folder := func(source, target string) func(*launcherv1alpha1.StartPlugin) {
		return commandsWith(func(r *corev1alpha1.Box) {
			r.Folders = append(r.Folders, &corev1alpha1.Folder{Source: source, Target: target, Writable: true})
		})
	}
	tests := map[string]struct {
		change func(*launcherv1alpha1.StartPlugin)
		want   string
	}{
		"with a name that is a path":  {func(s *launcherv1alpha1.StartPlugin) { s.Plugin = "../x" }, "name of a plugin"},
		"with the name of the core":   {func(s *launcherv1alpha1.StartPlugin) { s.Plugin = "core" }, "name of a plugin"},
		"with a start that is a path": {func(s *launcherv1alpha1.StartPlugin) { s.Instance = "../x" }, "does not name a start"},
		"with another digest":         {func(s *launcherv1alpha1.StartPlugin) { s.Program.Digest = make([]byte, 32) }, "another digest"},
		"without a digest":            {func(s *launcherv1alpha1.StartPlugin) { s.Program.Digest = nil }, "no digest"},
		"with a key nobody gave":      {func(s *launcherv1alpha1.StartPlugin) { s.Key = "other" }, "not given the key"},
		"with hosts and no gateway":   {func(s *launcherv1alpha1.StartPlugin) { s.Box.Hosts = hosts }, "no gateway"},
		"as a brain with a secret": {func(s *launcherv1alpha1.StartPlugin) {
			s.Key = "model"
			s.Box.Hosts = hosts
			s.Box.Secrets = []*corev1alpha1.Secret{secret}
		}, "no secret but the key"},
		"with a program that does not start": {func(s *launcherv1alpha1.StartPlugin) {
			s.Program.Path = "/etc/hostname"
			s.Program.Digest = digestOf("/etc/hostname")
		}, ""},
		"with a folder over its program":                        {withFolder(b.work, place, false), "has its program"},
		"with a folder of the commands over its program":        {folder(links, place), "has its program"},
		"with a folder where the bodies are":                    {withFolder(b.work, b.folder, false), "place of the folder of the bodies"},
		"with a folder of the commands where the bodies are":    {folder(links, filepath.Dir(b.folder)), "place of the folder of the bodies"},
		"with the folder of the body":                           {withFolder(b.folder, "/data", false), "every right"},
		"with the folder of the body behind links":              {withFolder(filepath.Join(links, "link"), "/data", false), "every right"},
		"with the folder of the bodies for the commands":        {folder(filepath.Dir(b.folder), "/data"), "every right"},
		"with the launcher's program to write":                  {withFolder(place, "/data", true), "program of the launcher"},
		"with the launcher's program for the commands to write": {folder(place, "/data"), "program of the launcher"},
		"with a socket for the commands": {commandsWith(func(r *corev1alpha1.Box) {
			r.Sockets = []*corev1alpha1.LocalSocket{{Name: "mica", Source: "/run/mica.sock"}}
		}), "no socket of the machine"},
		"with a secret for a host out of reach": {commandsWith(func(r *corev1alpha1.Box) {
			r.Hosts, r.Secrets = []string{"other.example.com:443"}, []*corev1alpha1.Secret{secret}
		}), "may not reach"},
		"with a private host that is no host": {commandsWith(func(r *corev1alpha1.Box) {
			r.Hosts, r.PrivateHosts = []string{"a.example.com:443"}, []string{"b.example.com:443"}
		}), "is not among the hosts"},
		"with a private host with a wildcard": {commandsWith(func(r *corev1alpha1.Box) {
			r.Hosts, r.PrivateHosts = []string{"*.example.com:443"}, []string{"*.example.com:443"}
		}), "not named in full"},
		"with placeholders that hold each other": {commandsWith(func(r *corev1alpha1.Box) {
			r.Hosts, r.Secrets = hosts, []*corev1alpha1.Secret{secret, inside}
		}), "hold each other"},
		"with placeholders that hold each other the other way round": {commandsWith(func(r *corev1alpha1.Box) {
			r.Hosts, r.Secrets = hosts, []*corev1alpha1.Secret{inside, secret}
		}), "hold each other"},
		"with command boxes without a folder":  {func(s *launcherv1alpha1.StartPlugin) { s.CommandBox = &corev1alpha1.Box{} }, "no folder"},
		"with a folder of its own beside them": {func(s *launcherv1alpha1.StartPlugin) { b.commands()(s); withFolder(b.work, "/data", false)(s) }, "no folder of its own"},
	}
	for name, tt := range tests {
		t.Run(name, func(t *testing.T) {
			_, err := b.try("one", func(s *launcherv1alpha1.StartPlugin) {
				s.Program = &corev1alpha1.Program{Path: s.Program.Path, Arguments: s.Program.Arguments, Digest: s.Program.Digest}
				tt.change(s)
			})
			require.Error(t, err)
			assert.Contains(t, err.Error(), tt.want)
			assert.Empty(t, b.Plugins())
		})
	}
	t.Run("with the key of a brain as a secret, whichever comes first", func(t *testing.T) {
		withKey := func(s *launcherv1alpha1.StartPlugin) { s.Key = "model" }
		withSecret := b.commands(func(r *corev1alpha1.Box) {
			r.Secrets = []*corev1alpha1.Secret{{Name: "model", Placeholder: "placeholder-0123456789"}}
		})
		brain := b.plugin("brain", withKey)
		_, err := b.try("other", withSecret)
		require.ErrorContains(t, err, "is the key of the brain")
		b.end(brain, 0)
		other := b.plugin("other", withSecret)
		_, err = b.try("brain", withKey)
		require.ErrorContains(t, err, "is the key of the brain")
		b.end(other, 0)
	})
	t.Run("as the second that may open boxes", func(t *testing.T) {
		b.hands()
		_, err := b.try("others", b.commands())
		assert.ErrorContains(t, err, "only one")
	})
}

func TestPlugin_ANewSocketEndsItAndAGoneOneDoesNot(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	path := filepath.Join(shortFolder(t), "s")
	listen := func() net.Listener {
		l, err := net.Listen("unix", path)
		require.NoError(t, err)
		return l
	}
	first := listen()
	p := b.plugin("one", func(s *launcherv1alpha1.StartPlugin) {
		s.Box.Sockets = []*corev1alpha1.LocalSocket{{Name: "mica", Source: path}}
	})
	require.Equal(t, "connected", p.do(task{Dial: []string{"unix", "/run/adam/sockets/mica"}}))
	require.NoError(t, first.Close())
	require.NoFileExists(t, path)
	// Two looks of the launcher.
	select {
	case <-b.plugins:
		require.Fail(t, "a socket that is gone ended the plugin")
	case <-time.After(11 * time.Second):
	}
	defer listen().Close()
	select {
	case ended := <-b.plugins:
		assert.Equal(t, p.instance, ended.GetInstance())
	case <-time.After(patience):
		require.Fail(t, "the plugin keeps a socket that leads nowhere")
	}
}

func TestPlugin_EveryProcessHasCoreDumpsOff(t *testing.T) {
	t.Parallel()
	// Of this test too, since a limit that is 0 already proves nothing.
	var limit unix.Rlimit
	require.NoError(t, unix.Getrlimit(unix.RLIMIT_CORE, &limit))
	limit.Cur = limit.Max
	require.NotZero(t, limit.Cur)
	require.NoError(t, unix.Setrlimit(unix.RLIMIT_CORE, &limit))
	b := newBody(t)
	b.hands()
	const limits = "for p in /proc/[0-9]*; do grep 'Max core file size' $p/limits | tr -s ' '; done 2>/dev/null | sort -u"
	want := "Max core file size 0 0 bytes"
	assert.Equal(t, want, strings.TrimSpace(b.plugin("one").shell(limits)))
	assert.Equal(t, want, strings.TrimSpace(b.command(limits)))
}

// limits are the weight and the most memory of the box whose record is in a folder.
func limits(t *testing.T, record string) string {
	t.Helper()
	group, err := os.ReadFile(filepath.Join("/proc", strconv.Itoa(supervisorOf(t, record)), "cgroup"))
	require.NoError(t, err)
	folder := filepath.Join("/sys/fs/cgroup", strings.TrimSpace(strings.TrimPrefix(string(group), "0::")))
	weight, err := os.ReadFile(filepath.Join(folder, "cpu.weight"))
	require.NoError(t, err)
	memory, err := os.ReadFile(filepath.Join(folder, "memory.max"))
	require.NoError(t, err)
	return strings.TrimSpace(string(weight)) + " " + strings.TrimSpace(string(memory))
}

// supervisorOf is the process that holds the lock of a box's supervisor.
func supervisorOf(t *testing.T, record string) int {
	t.Helper()
	f, err := os.OpenFile(filepath.Join(record, "alive"), os.O_RDWR, 0)
	require.NoError(t, err)
	defer f.Close()
	lock := unix.Flock_t{Type: unix.F_WRLCK}
	require.NoError(t, unix.FcntlFlock(f.Fd(), unix.F_GETLK, &lock))
	require.NotEqual(t, int16(unix.F_UNLCK), lock.Type)
	return int(lock.Pid)
}

func (b *body) recordOf(p *running) string {
	return filepath.Join(b.folder, "launcher", "plugins", p.name, p.instance)
}

func (b *body) recordOfBox(name *launcherv1alpha1.BoxName) string {
	return filepath.Join(b.folder, "launcher", "boxes", name.GetRepeatKey(), strconv.Itoa(int(name.GetSending())))
}

func TestBoxes_HaveTheLimitsOfTheirRules(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	hands := b.plugin("hands", b.commands(func(r *corev1alpha1.Box) { r.MaxMemoryBytes, r.CpuWeight = 128<<20, 70 }),
		func(s *launcherv1alpha1.StartPlugin) { s.Box.MaxMemoryBytes, s.Box.CpuWeight = 256<<20, 300 })
	assert.Equal(t, "300 268435456", limits(t, b.recordOf(hands)))
	name := named("long", 1)
	_, err := b.OpenBox(opening(name, "sleep 600"))
	require.NoError(t, err)
	b.awaitRunning(name)
	assert.Equal(t, "70 134217728", limits(t, b.recordOfBox(name)))
}

func TestBoxes_OneWhoseSupervisorHangsIsEnded(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	hands, name := b.hands(), named("hangs", 1)
	_, err := b.OpenBox(opening(name, "sleep 600"))
	require.NoError(t, err)
	b.awaitRunning(name)
	other := b.plugin("other")
	for _, record := range []string{b.recordOfBox(name), b.recordOf(other)} {
		require.NoError(t, unix.Kill(supervisorOf(t, record), unix.SIGSTOP))
	}
	_, err = b.SignalBox(&launcherv1alpha1.SignalBox{Name: name, Signal: 15, KillAfterMs: 1, Why: "cancel"})
	require.NoError(t, err)
	assert.NotNil(t, b.end(other, time.Millisecond).GetEnd().GetLost())
	assert.NotNil(t, b.await(name).GetEnded().GetLost(), "nobody saw how it ended")
	require.Len(t, b.Plugins(), 1)
	assert.Equal(t, hands.instance, b.Plugins()[0].GetInstance())
}

func TestPlugin_NoProgramOutsideTheBoxesIsInAFolderToWrite(t *testing.T) {
	t.Parallel()
	content, err := os.ReadFile("/usr/bin/sleep")
	require.NoError(t, err)
	// run starts a program by the name `program` in a folder, which is a link to it when linked is true.
	run := func(linked bool) (string, int) {
		folder, elsewhere := t.TempDir(), t.TempDir()
		name, path := filepath.Join(folder, "program"), filepath.Join(folder, "program")
		if linked {
			path = filepath.Join(elsewhere, "program")
			require.NoError(t, os.Symlink(path, name))
		}
		require.NoError(t, writeProgram(path, content))
		cmd := exec.Command(name, "600")
		require.NoError(t, cmd.Start())
		t.Cleanup(func() { _, _ = cmd.Process.Kill(), cmd.Wait() })
		return folder, cmd.Process.Pid
	}
	// tool puts a link to one of the machine's programs in a folder.
	tool := func(name string) (folder, path string) {
		folder = t.TempDir()
		path = filepath.Join(folder, name)
		require.NoError(t, os.Symlink("/usr/bin/"+name, path))
		return folder, path
	}
	for name, make := range map[string]func() (folder string, b *body, want string){
		"the core": func() (string, *body, string) {
			folder, pid := run(false)
			b := newBody(t)
			require.NoError(t, b.CoreRuns(pid))
			return folder, b, "the program of the core"
		},
		"the core behind a link": func() (string, *body, string) {
			folder, pid := run(true)
			b := newBody(t)
			require.NoError(t, b.CoreRuns(pid))
			return folder, b, "the program of the core"
		},
		"the command line": func() (string, *body, string) {
			folder, pid := run(false)
			return folder, newBody(t, func(c *launcher.Config) { c.Parent = pid }), "the program of the command line"
		},
		"the command line behind a link": func() (string, *body, string) {
			folder, pid := run(true)
			return folder, newBody(t, func(c *launcher.Config) { c.Parent = pid }), "the program of the command line"
		},
		"bubblewrap": func() (string, *body, string) {
			folder, path := tool("bwrap")
			return folder, newBody(t, func(c *launcher.Config) { c.Maker = newMaker(t, box.Tools{Bubblewrap: path}) }), "what the launcher starts itself"
		},
		"systemd-run": func() (string, *body, string) {
			folder, path := tool("systemd-run")
			return folder, newBody(t, func(c *launcher.Config) { c.Maker = newMaker(t, box.Tools{SystemdRun: path}) }), "what the launcher starts itself"
		},
		"busctl": func() (string, *body, string) {
			folder, path := tool("busctl")
			return folder, newBody(t, func(c *launcher.Config) { c.Maker = newMaker(t, box.Tools{Busctl: path}) }), "what the launcher starts itself"
		},
		"the gateway": func() (string, *body, string) {
			folder, path := tool("env")
			g := newGateway(t)
			g.program = path
			return folder, newBody(t, func(c *launcher.Config) { c.Gateway = g }), "the program of the gateway"
		},
	} {
		t.Run(name, func(t *testing.T) {
			folder, b, want := make()
			_, err := b.try("one", withFolder(folder, "/data", true))
			require.ErrorContains(t, err, want)
			_, err = b.try("one", b.commands(func(r *corev1alpha1.Box) { r.Folders[0].Source = folder }))
			require.ErrorContains(t, err, want)
			b.end(b.plugin("one", withFolder(folder, "/data", false)), 0)
			b.end(b.plugin("one", withFolder(b.work, "/data", true)), 0)

			// Nor in one of another body, also while this one does not run.
			other := bodyIn(t, folderOfBody(t, filepath.Dir(b.folder), "other"))
			b.shut()
			_, err = other.try("one", withFolder(folder, "/data", true))
			require.ErrorContains(t, err, want+" of the body one")
			other.end(other.plugin("one", withFolder(folder, "/data", false)), 0)
			other.end(other.plugin("one", withFolder(other.work, "/data", true)), 0)
		})
	}
}

func TestPlugin_GetsNoFolderToWriteWhenAProgramOutsideIsNotKnown(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	disguised := exec.Command("sleep", "600")
	disguised.Args[0] = "/usr/bin/env"
	require.NoError(t, disguised.Start())
	defer func() { _, _ = disguised.Process.Kill(), disguised.Wait() }()
	// For a moment after the start it is still seen as the program that started it.
	require.Eventually(t, func() bool {
		said, err := os.ReadFile(fmt.Sprintf("/proc/%d/cmdline", disguised.Process.Pid))
		return err == nil && string(said) == "/usr/bin/env\x00600\x00"
	}, 10*time.Second, time.Millisecond)
	// The first process of the machine is another user's.
	for pid, want := range map[int]string{1: "cannot be read", disguised.Process.Pid: "does not lead to"} {
		require.NoError(t, b.CoreRuns(pid))
		_, err := b.try("one", withFolder(b.work, "/data", true))
		require.ErrorContains(t, err, want)
		b.end(b.plugin("one", withFolder(b.work, "/data", false)), 0)
		other := newBody(t, func(c *launcher.Config) { c.Parent = pid })
		_, err = other.try("one", withFolder(other.work, "/data", true))
		require.ErrorContains(t, err, want)
	}
}

func TestPlugin_NoBoxSaysWhatAnotherGets(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	inner, link, socket := filepath.Join(b.work, "data"), filepath.Join(b.work, "link"), filepath.Join(b.work, "socket")
	require.NoError(t, os.Mkdir(inner, 0o700))
	require.NoError(t, os.Symlink(t.TempDir(), link))
	l, err := net.Listen("unix", socket)
	require.NoError(t, err)
	defer l.Close()
	withSocket := func(s *launcherv1alpha1.StartPlugin) {
		s.Box.Sockets = []*corev1alpha1.LocalSocket{{Name: "mica", Source: socket}}
	}
	and := func(source string) func(*corev1alpha1.Box) {
		return func(r *corev1alpha1.Box) {
			r.Folders = append(r.Folders, &corev1alpha1.Folder{Source: source, Target: "/data"})
		}
	}
	const want = "where a box of"
	for _, source := range []string{inner, link} {
		_, err := b.try("hands", b.commands(and(source)))
		require.ErrorContains(t, err, want, "in one box")
	}
	other := t.TempDir()
	hands := b.hands(and(other))
	for name, change := range map[string]func(*launcherv1alpha1.StartPlugin){
		"a folder": withFolder(inner, "/data", false), "a folder behind a link": withFolder(link, "/data", false), "a socket": withSocket,
	} {
		_, err := b.try("one", change)
		require.ErrorContains(t, err, want, name)
	}
	b.end(b.plugin("one", withFolder(b.work, "/data", true)), 0)
	// The next launcher knows what those have that run.
	b.shut()
	b.open()
	_, err = b.try("one", withFolder(inner, "/data", false))
	require.ErrorContains(t, err, want)
	// And in the other order.
	b.end(hands, 0)
	b.end(b.plugin("hands"), 0)
	one := b.plugin("one", withFolder(inner, "/data", false))
	_, err = b.try("hands", b.commands())
	require.ErrorContains(t, err, want)
	b.end(one, 0)
	b.hands()
}

func TestPlugin_ACommandOfAnEarlierSpecCounts(t *testing.T) {
	t.Parallel()
	for name, between := range map[string]func(*testing.T, *body){
		"the same launcher": func(*testing.T, *body) {},
		"a new launcher":    func(_ *testing.T, b *body) { b.shut(); b.open() },
		"a new launcher without the list": func(t *testing.T, b *body) {
			b.shut()
			require.NoError(t, os.RemoveAll(filepath.Join(filepath.Dir(b.folder), ".machine", "given")))
			b.open()
		},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			b := newBody(t)
			inner := filepath.Join(b.work, "data")
			require.NoError(t, os.Mkdir(inner, 0o700))
			hands, old := b.hands(), named("old", 1)
			_, err := b.OpenBox(opening(old, "sleep 600"))
			require.NoError(t, err)
			b.awaitRunning(old)
			if name != "a new launcher without the list" {
				b.end(hands, 0)
			}
			between(t, b)
			narrowed := b.commands(func(r *corev1alpha1.Box) { r.Folders[0].Source = inner })
			if name == "a new launcher without the list" {
				_, err = b.try("one", withFolder(inner, "/data", false))
				require.ErrorContains(t, err, "where a box of hands")
				return
			}
			_, err = b.try("hands", narrowed)
			require.ErrorContains(t, err, "where a box of hands")
			_, err = b.SignalBox(&launcherv1alpha1.SignalBox{Name: old, Signal: 9})
			require.NoError(t, err)
			b.await(old)
			b.plugin("hands", narrowed)
			require.Equal(t, "", b.command("ls -A /work"))
		})
	}
}

func TestPlugin_NoBoxSaysWhatThatOfAnotherBodyGets(t *testing.T) {
	t.Parallel()
	bodies := filepath.Join(shortFolder(t), "bodies")
	a, b := bodyIn(t, folderOfBody(t, bodies, "a")), bodyIn(t, folderOfBody(t, bodies, "b"))
	inner, link := filepath.Join(a.work, "data"), filepath.Join(a.work, "link")
	secret := t.TempDir()
	require.NoError(t, os.WriteFile(filepath.Join(secret, "secret"), []byte("not in the spec"), 0o600))
	require.NoError(t, os.Mkdir(inner, 0o700))
	require.NoError(t, os.Symlink(secret, link))
	const want = "where a box of hands of a may write"
	refused := func(when string) {
		t.Helper()
		for _, source := range []string{inner, link} {
			_, err := b.try("one", withFolder(source, "/data", false))
			require.ErrorContains(t, err, want, when)
			_, err = b.try("hands", b.commands(func(r *corev1alpha1.Box) { r.Folders[0].Source = source }))
			require.ErrorContains(t, err, want, when)
		}
	}
	hands := a.hands()
	refused("while the plugin runs")
	a.shut()
	refused("while the plugin runs, and no launcher")
	a.open()

	// A command that swaps the folder for a link and back all the time.
	swaps := named("swaps", 1)
	_, err := a.OpenBox(opening(swaps, "cd /work; while :; do mv data kept; ln -s "+secret+" data; rm data; mv kept data; done"))
	require.NoError(t, err)
	a.awaitRunning(swaps)
	for range 20 {
		_, err := b.try("one", withFolder(inner, "/data", false))
		require.Error(t, err)
	}
	a.end(hands, 0)
	a.shut()
	_, err = b.try("one", withFolder(inner, "/data", false))
	require.Error(t, err, "while the command runs, and no launcher")
	a.open()
	_, err = a.SignalBox(&launcherv1alpha1.SignalBox{Name: swaps, Signal: 9})
	require.NoError(t, err)
	a.await(swaps)

	// Nothing runs that could put a link there, but one may be left.
	require.NoError(t, os.RemoveAll(inner))
	require.NoError(t, os.Symlink(secret, inner))
	b.shut()
	b.open()
	_, err = b.try("one", withFolder(inner, "/data", false))
	require.ErrorContains(t, err, "passes the link "+inner)
	require.NoError(t, os.Remove(inner))
	require.NoError(t, os.Mkdir(inner, 0o700))
	one := b.plugin("one", withFolder(inner, "/data", false))
	require.NotContains(t, one.shell("ls /data"), "secret")

	// And in the other order.
	_, err = a.try("hands", a.commands())
	require.ErrorContains(t, err, "for one of b")
	b.end(one, 0)
	a.hands()
}

func TestPlugin_GetsNothingThroughALinkInABodysFolder(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.hands()
	b.command("ln -s /usr/share ~/project")
	_, err := b.try("one", withFolder(filepath.Join(b.folder, "launcher", "agent", "home", "project"), "/data", false))
	require.ErrorContains(t, err, "in the folder of the bodies")
}

func TestNewService_RunsNoProgramThatABoxOfAnotherBodyCouldChange(t *testing.T) {
	t.Parallel()
	bodies := filepath.Join(shortFolder(t), "bodies")
	a, b := bodyIn(t, folderOfBody(t, bodies, "a")), bodyIn(t, folderOfBody(t, bodies, "b"))
	path := filepath.Join(a.work, "program")
	content, err := os.ReadFile("/usr/bin/sleep")
	require.NoError(t, err)
	require.NoError(t, writeProgram(path, content))
	cmd := exec.Command(path, "600")
	require.NoError(t, cmd.Start())
	defer func() { _, _ = cmd.Process.Kill(), cmd.Wait() }()
	hands := a.hands()
	const want = "where a box of hands of a may write"
	require.ErrorContains(t, b.CoreRuns(cmd.Process.Pid), want)
	config := b.config
	config.Folder, config.Parent = folderOfBody(t, bodies, "c"), cmd.Process.Pid
	_, err = launcher.NewService(t.Context(), config)
	require.ErrorContains(t, err, want)

	a.end(hands, 0)
	require.NoError(t, b.CoreRuns(cmd.Process.Pid))
	_, err = a.try("hands", a.commands())
	require.ErrorContains(t, err, "the core of the body b")
	// The next launcher of the body knows the core before it connects.
	b.shut()
	b.open()
	_, err = a.try("hands", a.commands())
	require.ErrorContains(t, err, "the core of the body b")
	// The programs of a body that was deleted are nobody's.
	b.shut()
	kept := b.folder + "-kept"
	require.NoError(t, os.Rename(b.folder, kept))
	a.end(a.plugin("hands", a.commands()), 0)
	require.NoError(t, os.Rename(kept, b.folder))
}

func TestPlugin_GetsNothingWhoseNameLeadsElsewhereSinceItWasOpened(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	inner, secret := filepath.Join(b.work, "data"), t.TempDir()
	require.NoError(t, os.WriteFile(filepath.Join(secret, "secret"), nil, 0o600))
	hands := b.hands()
	b.command("ln -s " + secret + " data")
	b.end(hands, 0)

	// The look waits for this lock, and by then the folder is open.
	guard, err := os.OpenFile(filepath.Join(filepath.Dir(b.folder), ".machine", "guard"), os.O_RDWR, 0)
	require.NoError(t, err)
	defer guard.Close()
	require.NoError(t, unix.Flock(int(guard.Fd()), unix.LOCK_EX))
	tried := make(chan error, 1)
	go func() {
		_, err := b.try("one", withFolder(inner, "/data", false))
		tried <- err
	}()
	require.Eventually(t, func() bool {
		open, err := filepath.Glob("/proc/self/fd/*")
		require.NoError(t, err)
		return slices.ContainsFunc(open, func(fd string) bool { to, err := os.Readlink(fd); return err == nil && to == secret })
	}, patience, time.Millisecond)
	// What a command does last before it ends.
	require.NoError(t, os.Remove(inner))
	require.NoError(t, os.Mkdir(inner, 0o700))
	require.NoError(t, unix.Flock(int(guard.Fd()), unix.LOCK_UN))
	require.ErrorContains(t, <-tried, "led to "+secret+" a moment ago")
}
