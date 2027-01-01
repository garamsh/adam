package launcher_test

import (
	"crypto/rand"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/types/known/durationpb"

	"github.com/garamsh/adam/internal/launcher"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

const (
	ranScript = "echo ran >> /work/ran"
	asked     = launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_ASKED
	cancelled = launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_CANCELLED
)

func ran(t *testing.T, work string) int {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(work, "ran"))
	if !os.IsNotExist(err) {
		require.NoError(t, err)
	}
	return strings.Count(string(b), "ran\n")
}

func TestBoxes_ANameNobodyOpenedIsTakenByTheQuestion(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.hands()
	state, err := b.LookAtBox(named("late", 3))
	require.NoError(t, err)
	assert.Equal(t, asked, state.GetNotStarted().GetCause())
	_, err = b.OpenBox(opening(named("late", 3), ranScript))
	require.ErrorIs(t, err, launcher.ErrBoxExists)
	_, err = b.OpenBox(opening(named("late", 4), ranScript))
	require.NoError(t, err, "the control")
	require.NotNil(t, b.await(named("late", 4)).GetEnded())
	assert.Equal(t, 1, ran(t, b.work))
}

func TestBoxes_AStopBeforeTheBoxTakesItsName(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.hands()
	state, err := b.SignalBox(&launcherv1alpha1.SignalBox{Name: named("early", 1), Signal: 15, Why: "cancel"})
	require.NoError(t, err)
	require.Equal(t, cancelled, state.GetNotStarted().GetCause())
	_, err = b.OpenBox(opening(named("early", 1), ranScript))
	require.ErrorIs(t, err, launcher.ErrBoxExists)
}

func TestBoxes_AStoppedCommandIsEndedWithItsChildren(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.hands()
	name := named("stands", 1)
	_, err := b.OpenBox(opening(name, "trap '' TERM; echo x > /work/ready; sleep 600 & kill -STOP $! $$"))
	require.NoError(t, err)
	require.Eventually(t, func() bool { _, err := os.Stat(filepath.Join(b.work, "ready")); return err == nil }, patience, 5*time.Millisecond)
	_, err = b.SignalBox(&launcherv1alpha1.SignalBox{Name: name, Signal: 15, KillAfterMs: 200, Why: "cancel"})
	require.NoError(t, err)
	state := b.await(name)
	assert.Equal(t, int32(9), state.GetEnded().GetSignal())
	assert.Equal(t, "cancel", state.GetWhy())
}

func TestBoxes_ReachOnlyWhatTheirRulesName(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	readOnly := t.TempDir()
	require.NoError(t, os.WriteFile(filepath.Join(readOnly, "f"), []byte("content"), 0o600))
	require.NoError(t, os.WriteFile(filepath.Join(b.folder, "store"), []byte("content"), 0o600))
	b.hands(func(r *corev1alpha1.Box) {
		r.Folders = append(r.Folders, &corev1alpha1.Folder{Source: readOnly, Target: "/look"})
	})
	assert.Equal(t, "/work\n", b.command("pwd"))
	assert.Equal(t, "content", b.command("cat /look/f"))
	b.command("echo x > ~/kept; echo x > /tmp/gone; echo x > /work/f")
	assert.Equal(t, "/home/agent/kept\n", b.command("ls ~/kept /tmp/gone 2>/dev/null"), "a home that stays and an empty /tmp")
	assert.FileExists(t, filepath.Join(b.work, "f"))
	assert.Equal(t, "", b.command("for f in /look/new /look/f /run/adam/outputs/f /etc/f /f; do { echo x > $f; } 2>/dev/null && echo written $f; done"))
	assert.Equal(t, "", b.command("ls -d '"+b.folder+"' '"+b.work+"' /run/adam/boxes /run/adam/gateway 2>/dev/null"))
	assert.Equal(t, "", b.command("{ echo > /dev/tcp/127.0.0.1/3128; } 2>/dev/null && echo connected"))
}

func TestBoxes_ASecretIsInTheGatewaysTableAndNoBox(t *testing.T) {
	t.Parallel()
	const placeholder = "placeholder-0123456789"
	// Made here, since the program of the plugins, which holds the text of this test, is on the disk too.
	value := rand.Text()
	g := newGateway(t)
	b := newBody(t, func(c *launcher.Config) { c.Gateway, c.Secrets = g, map[string][]byte{"code-host": []byte(value)} })
	hosts := []string{"code.example.com:443", "other.example.com:443"}
	hands := b.hands(func(r *corev1alpha1.Box) {
		r.Hosts = hosts
		r.Secrets = []*corev1alpha1.Secret{{Name: "code-host", Hosts: hosts[:1], Placeholder: placeholder}}
	})
	want := launcher.Door{Box: "commands", Hosts: hosts, Secrets: []launcher.Secret{{Name: "code-host", Hosts: hosts[:1], Placeholder: placeholder, Value: []byte(value)}}}
	assert.Equal(t, []launcher.Door{want}, g.table())

	// Not the outputs: this command's own is among them, and what it reads there grows by what it reads.
	seen := b.command("env; cat /proc/[0-9]*/environ | tr '\\0' '\\n'; find /run /etc /home /work /tmp -path /run/adam/outputs -prune -o -type f ! -name supervisor -exec head -qc 1M {} + 2>/dev/null; cat /proc/[0-9]*/cmdline")
	assert.Contains(t, seen, placeholder)
	assert.Contains(t, seen, "the CA of this body")
	assert.NotContains(t, seen, value)
	assert.NotContains(t, hands.shell("env; cat /proc/[0-9]*/environ; find /run /etc /home /tmp -type f ! -name supervisor -exec cat {} + 2>/dev/null"), value)
	assert.Empty(t, everyFile(t, b.folder, value), "on the disk")
	// The way out is the door of the commands, through the loopback of the box.
	assert.Equal(t, "the door of commands", b.command("cat < /dev/tcp/127.0.0.1/3128"))
	assert.Contains(t, b.command("cat /run/adam/ca.pem"), "the CA of this body")
	assert.Greater(t, len(b.command("cat /run/adam/ca.pem")), len(g.ca)+1000, "with the CAs of the machine")

	// A launcher that is started anew gives the whole table again.
	b.shut()
	g.doors = nil
	b.open()
	assert.Equal(t, []launcher.Door{want}, g.table())
}

func TestBoxes_TheUnitKeepsItsIdentityWithItsFolder(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	shared := t.TempDir()
	made := func(r *corev1alpha1.Box) {
		r.Folders[0].Source = ""
		r.Folders = append(r.Folders, &corev1alpha1.Folder{Source: shared, Target: "/shared"})
	}
	hands := b.hands(made)
	first, err := b.Unit()
	require.NoError(t, err)
	assert.Equal(t, "/work", first.GetFolder())
	assert.NotEmpty(t, first.GetIdentity().GetOwn())
	assert.Len(t, first.GetIdentity().GetMark(), 16)
	require.Len(t, first.GetFolders(), 2, "every folder of the boxes")
	assert.Equal(t, "/work true, /shared false", fmt.Sprintf("%s %t, %s %t", first.GetFolders()[0].GetTarget(),
		first.GetFolders()[0].GetWritable(), first.GetFolders()[1].GetTarget(), first.GetFolders()[1].GetWritable()))
	b.command("echo x > /work/f")
	b.shut()
	b.open()
	again, err := b.Unit()
	require.NoError(t, err)
	assert.Equal(t, first.GetIdentity().GetOwn(), again.GetIdentity().GetOwn())
	assert.Equal(t, first.GetIdentity().GetMark(), again.GetIdentity().GetMark())

	b.end(hands, 0)
	require.NoError(t, os.RemoveAll(filepath.Join(b.folder, "launcher", "agent", "folder")))
	b.hands(made)
	anew, err := b.Unit()
	require.NoError(t, err)
	assert.NotEqual(t, first.GetIdentity().GetOwn(), anew.GetIdentity().GetOwn(), "a folder that was made anew is another unit")
	assert.Equal(t, first.GetIdentity().GetMark(), anew.GetIdentity().GetMark())
	assert.Equal(t, "", b.command("ls"))

	b.end(&running{name: "hands", instance: b.Plugins()[0].GetInstance()}, 0)
	b.hands()
	person, err := b.Unit()
	require.NoError(t, err)
	assert.Empty(t, person.GetIdentity().GetOwn(), "a folder of the person's has no identity that Adam gave")
}

func TestBoxes_ACommandWhoseTimeIsOverIsExpired(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.hands()
	for key, within := range map[string]time.Duration{"now": 0, "before": -time.Second} {
		open := opening(named(key, 1), "touch ran")
		open.StartWithin = durationpb.New(within)
		_, err := b.OpenBox(open)
		require.NoError(t, err)
		state := b.await(named(key, 1))
		assert.Equal(t, launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_EXPIRED, state.GetNotStarted().GetCause())
	}
	open := opening(named("unsaid", 1), "touch ran")
	open.StartWithin = nil
	_, err := b.OpenBox(open)
	require.ErrorContains(t, err, "until when")
	assert.Equal(t, "", b.command("ls"))
}

func TestBoxes_AForgottenActionIsNotRunAgain(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.hands()
	name := named("done", 1)
	_, err := b.OpenBox(opening(name, "echo out"))
	require.NoError(t, err)
	b.await(name)
	require.NoError(t, b.ForgetBox("done"))
	boxes, err := b.Boxes()
	require.NoError(t, err)
	assert.Empty(t, boxes)
	assert.Equal(t, "out\n", b.output(name), "its output stays for a while")
	for _, n := range []uint32{1, 2} {
		_, err = b.OpenBox(opening(named("done", n), ranScript))
		require.ErrorIs(t, err, launcher.ErrBoxExists)
	}
}

func TestBoxes_AForgottenConversationLeavesNothingAndStartsNothing(t *testing.T) {
	t.Parallel()
	const old, other = "aaaaaaaaaaaa-", "bbbbbbbbbbbb-"
	// Made here, since the program of the plugins, which holds the text of this test, is on the disk too.
	secret := rand.Text()
	b := newBody(t)
	b.hands()
	say := "echo " + secret + "; echo " + secret + " >&2"
	for _, name := range []*launcherv1alpha1.BoxName{named(old+"ended", 1), named(old+"forgotten", 1), named(other+"ended", 1)} {
		_, err := b.OpenBox(opening(name, say))
		require.NoError(t, err)
		require.NotNil(t, b.await(name).GetEnded())
	}
	require.NoError(t, b.ForgetBox(old+"forgotten"))
	runs := named(old+"runs", 1)
	// It would go on for long, and does not end when it is asked to.
	_, err := b.OpenBox(opening(runs, "trap '' TERM; "+say+"; touch /work/made; while :; do echo "+secret+"; sleep 0.01; done"))
	require.NoError(t, err)
	b.awaitRunning(runs)
	require.Eventually(t, func() bool { _, err := os.Stat(filepath.Join(b.work, "made")); return err == nil }, patience, 5*time.Millisecond)

	require.NoError(t, b.EraseBoxes(old))
	found := everyFile(t, b.folder, secret)
	require.Len(t, found, 1, "%v", found)
	assert.Contains(t, found[0], other)
	assert.FileExists(t, filepath.Join(b.work, "made"), "what it made stays")

	// What was still on its way starts nothing, also after a restart, and is not asked for in vain.
	for range 2 {
		for _, n := range []uint32{1, 2} {
			_, err = b.OpenBox(opening(named(old+"runs", n), ranScript))
			require.ErrorIs(t, err, launcher.ErrBoxExists)
			state, err := b.LookAtBox(named(old+"runs", n))
			require.NoError(t, err)
			assert.NotNil(t, state.GetNotStarted())
		}
		b.shut()
		b.open()
	}
	assert.Zero(t, ran(t, b.work))
	boxes, err := b.Boxes()
	require.NoError(t, err)
	require.Len(t, boxes, 1)
	require.NoError(t, b.EraseBoxes(old), "the same again")
	require.Error(t, b.EraseBoxes("../outputs"))
}

func TestBoxes_OneThatIsStartingWhenItsConversationIsForgottenLeavesNothing(t *testing.T) {
	t.Parallel()
	const old = "aaaaaaaaaaaa-"
	b := newBody(t)
	b.hands()
	for round := range 20 {
		name := named(fmt.Sprintf("%s%d", old, round), 1)
		_, err := b.OpenBox(opening(name, ranScript))
		if round > 0 {
			require.ErrorIs(t, err, launcher.ErrBoxExists)
			continue
		}
		require.NoError(t, err)
		require.NoError(t, b.EraseBoxes(old))
	}
	// The launcher is done with all that it had begun when it is shut.
	b.shut()
	for _, folder := range []string{"boxes", "outputs"} {
		left, err := filepath.Glob(filepath.Join(b.folder, "launcher", folder, old+"*"))
		require.NoError(t, err)
		assert.Empty(t, left)
	}
}

func TestBoxes_AnEraseThatWasCutShortIsDoneByTheNext(t *testing.T) {
	t.Parallel()
	const old = "aaaaaaaaaaaa-"
	secret := rand.Text()
	b := newBody(t)
	b.hands()
	outputs, boxes := filepath.Join(b.folder, "launcher", "outputs"), filepath.Join(b.folder, "launcher", "boxes")
	// The folder of the action is gone, and its output is not; another was on its way out.
	require.NoError(t, os.WriteFile(filepath.Join(outputs, old+"1.1.log"), []byte(secret), 0o600))
	require.NoError(t, os.MkdirAll(filepath.Join(boxes, ".dropped-"+old+"2", "1"), 0o700))
	require.NoError(t, os.WriteFile(filepath.Join(boxes, ".dropped-"+old+"2", "1", "notes"), []byte(secret), 0o600))
	require.NoError(t, b.EraseBoxes(old))
	assert.Empty(t, everyFile(t, b.folder, secret))
}

func TestNewService_WaitsForWhatTheLastOneWasStarting(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.shut()
	// As a process holds it that was to become a program when its launcher ended.
	held, err := os.Open(filepath.Join(b.folder, "launcher", "lock"))
	require.NoError(t, err)
	defer held.Close()
	// Not at once: a process that another test is starting may hold the lock that was just let go.
	require.NoError(t, unix.Flock(int(held.Fd()), unix.LOCK_EX))
	freed := make(chan error, 1)
	time.AfterFunc(100*time.Millisecond, func() { freed <- unix.Flock(int(held.Fd()), unix.LOCK_UN) })
	b.open()
	require.NoError(t, <-freed)
}

func TestNewService_IsRefused(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	_, err := launcher.NewService(t.Context(), b.config)
	require.ErrorContains(t, err, "another launcher")
	config := b.config
	config.Folder = t.TempDir()
	require.NoError(t, os.Chmod(config.Folder, 0o750))
	_, err = launcher.NewService(t.Context(), config)
	require.ErrorContains(t, err, "its owner alone")
}

func TestBoxes_AFolderThatChangedSinceIsLookedAtAgain(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	link := filepath.Join(t.TempDir(), "link")
	require.NoError(t, os.Symlink(b.work, link))
	b.hands(func(r *corev1alpha1.Box) { r.Folders[0].Source = link })
	for n, to := range []string{b.work, t.TempDir(), b.folder, filepath.Dir(b.folder), filepath.Dir(itself().GetPath())} {
		require.NoError(t, os.Remove(link))
		require.NoError(t, os.Symlink(to, link))
		name := named("looks", uint32(n+1))
		_, err := b.OpenBox(opening(name, "ls -a"))
		require.NoError(t, err)
		state := b.await(name)
		assert.Equal(t, n == 0, state.GetEnded() != nil, "%s: %v", to, state)
	}
}

func TestBoxes_OneThatRunsIsNotForgotten(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	b.hands()
	name := named("long", 1)
	_, err := b.OpenBox(opening(name, "sleep 600"))
	require.NoError(t, err)
	b.awaitRunning(name)
	require.ErrorContains(t, b.ForgetBox("long"), "has not ended")
	boxes, err := b.Boxes()
	require.NoError(t, err)
	require.Len(t, boxes, 1)
	_, err = b.SignalBox(&launcherv1alpha1.SignalBox{Name: name, Signal: 9})
	require.NoError(t, err)
	b.await(name)
	require.NoError(t, b.ForgetBox("long"))
}

func TestNewService_TakesUpWhatACrashOrADiskSpoiled(t *testing.T) {
	t.Parallel()
	b := newBody(t)
	hands := b.hands()
	for _, key := range []string{"whole", "broken", "closed"} {
		_, err := b.OpenBox(opening(named(key, 1), ranScript))
		require.NoError(t, err)
		require.NotNil(t, b.await(named(key, 1)).GetEnded())
	}
	b.shut()
	boxes := filepath.Join(b.folder, "launcher", "boxes")
	require.NoError(t, os.WriteFile(filepath.Join(boxes, "broken", "1", "end"), []byte("{"), 0o600))
	require.NoError(t, os.Chmod(filepath.Join(boxes, "closed"), 0))
	t.Cleanup(func() { _ = os.Chmod(filepath.Join(boxes, "closed"), 0o700) })
	require.NoError(t, os.MkdirAll(filepath.Join(boxes, "cut", "1"), 0o700))
	require.NoError(t, os.MkdirAll(filepath.Join(boxes, ".dropped-half", "1"), 0o700))
	// A plugin whose record a crash cut short.
	plugins := filepath.Join(b.folder, "launcher", "plugins")
	require.NoError(t, os.MkdirAll(filepath.Join(plugins, "cut", "first"), 0o700))
	order, err := os.ReadFile(filepath.Join(plugins, "hands", hands.instance+".start"))
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(filepath.Join(plugins, "cut", "first.start"), order, 0o600))
	b.open()

	list, err := b.Boxes()
	require.NoError(t, err)
	seen := map[string]string{}
	for _, state := range list {
		seen[state.GetName().GetRepeatKey()] = fmt.Sprintf("%T", state.GetState())
	}
	// It may have run, so it is not called one that did not start.
	broken, err := b.LookAtBox(named("broken", 1))
	require.NoError(t, err)
	assert.NotNil(t, broken.GetEnded().GetLost())
	cut, err := b.LookAtBox(named("cut", 1))
	require.NoError(t, err)
	assert.Equal(t, asked, cut.GetNotStarted().GetCause())
	assert.Contains(t, seen, "whole")
	assert.Contains(t, seen, "broken")
	assert.NotContains(t, seen, ".dropped-half")
	assert.NoDirExists(t, filepath.Join(boxes, ".dropped-half"))
	assert.Len(t, b.Plugins(), 1)
	_, err = b.OpenBox(opening(named("next", 1), ranScript))
	require.NoError(t, err, "the control: it works on")
	require.NotNil(t, b.await(named("next", 1)).GetEnded())
}

func TestBoxes_NoMoreThanTheLimitRunAtTheSameTime(t *testing.T) {
	t.Parallel()
	b := newBody(t, func(c *launcher.Config) { c.MaxBoxes = 2 })
	b.hands()
	for _, key := range []string{"one", "two"} {
		_, err := b.OpenBox(opening(named(key, 1), "sleep 600"))
		require.NoError(t, err)
		b.awaitRunning(named(key, 1))
	}
	// Those of the launcher before this one count too.
	for range 2 {
		_, err := b.OpenBox(opening(named("three", 1), ranScript))
		require.ErrorContains(t, err, "2 commands run already")
		_, err = b.OpenBox(opening(named("one", 1), ranScript))
		require.ErrorIs(t, err, launcher.ErrBoxExists)
		b.shut()
		b.open()
	}
	_, err := b.SignalBox(&launcherv1alpha1.SignalBox{Name: named("one", 1), Signal: 9})
	require.NoError(t, err)
	b.await(named("one", 1))
	_, err = b.OpenBox(opening(named("three", 1), ranScript))
	require.NoError(t, err, "its name was not used")
	require.NotNil(t, b.await(named("three", 1)).GetEnded())
	assert.Equal(t, 1, ran(t, b.work))
}

func TestBoxes_NoneStartsWhenTooMuchOutputIsKept(t *testing.T) {
	t.Parallel()
	b := newBody(t, func(c *launcher.Config) { c.MaxOutput = 10 })
	b.hands()
	long, much := named("long", 1), named("much", 1)
	for name, script := range map[*launcherv1alpha1.BoxName]string{long: "until [ -e /work/go ]; do sleep 0.01; done; echo on", much: "printf 0123456789"} {
		_, err := b.OpenBox(opening(name, script))
		require.NoError(t, err)
	}
	b.await(much)
	_, err := b.OpenBox(opening(named("next", 1), ranScript))
	require.ErrorContains(t, err, "10 bytes")
	require.NoError(t, os.WriteFile(filepath.Join(b.work, "go"), nil, 0o600))
	assert.Zero(t, b.await(long).GetEnded().GetExitStatus())
	assert.Equal(t, "on\n", b.output(long), "what runs goes on")
	require.NoError(t, b.ForgetBox("much"))
	_, err = b.OpenBox(opening(named("next", 1), ranScript))
	require.NoError(t, err)
	require.NotNil(t, b.await(named("next", 1)).GetEnded())
}
