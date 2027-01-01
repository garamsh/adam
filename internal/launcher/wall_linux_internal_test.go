package launcher

import (
	"github.com/garamsh/adam/internal/launcher/box"
	"log/slog"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

func TestWall_KeepsTheFolderOfTheBodiesOut(t *testing.T) {
	t.Parallel()
	// Short, since sockets are in it.
	top, err := os.MkdirTemp("", "")
	require.NoError(t, err)
	defer os.RemoveAll(top)
	bodies, beside := filepath.Join(top, "above", "bodies"), filepath.Join(top, "above", "beside")
	for _, folder := range []string{filepath.Join(bodies, "one", "launcher"), filepath.Join(bodies, "two"), beside} {
		require.NoError(t, os.MkdirAll(folder, 0o700))
	}
	for name, to := range map[string]string{"to-body": filepath.Join(bodies, "one"), "to-bodies": bodies, "to-above": filepath.Join(top, "above"), "to-beside": beside} {
		require.NoError(t, os.Symlink(to, filepath.Join(top, name)))
	}
	require.NoError(t, os.Symlink("to-body", filepath.Join(top, "to-link")))
	for _, path := range []string{filepath.Join(bodies, "one", "core.sock"), filepath.Join(beside, "own.sock")} {
		l, err := net.Listen("unix", path)
		require.NoError(t, err)
		defer l.Close()
	}
	// The path that the launcher was given has a link in it too.
	w, err := newWall(filepath.Join(top, "to-bodies", "one"))
	require.NoError(t, err)

	for _, path := range []string{
		"/", top, filepath.Join(top, "above"), bodies, filepath.Join(bodies, "one"), filepath.Join(bodies, "two"), filepath.Join(bodies, "one", "launcher"),
		filepath.Join(top, "to-body"), filepath.Join(top, "to-bodies"), filepath.Join(top, "to-above"), filepath.Join(top, "to-link"),
		filepath.Join(top, "to-bodies", "one", "launcher"), filepath.Join(beside, "..", "bodies"),
	} {
		_, err := w.open(path, false)
		assert.ErrorIs(t, err, errBodies, path)
	}
	_, err = w.open(filepath.Join(bodies, "one", "core.sock"), true)
	assert.ErrorIs(t, err, errBodies)
	_, err = w.open(filepath.Join(top, "to-body", "core.sock"), true)
	assert.ErrorIs(t, err, errBodies)

	for path, socket := range map[string]bool{beside: false, filepath.Join(top, "to-beside"): false, filepath.Join(beside, "own.sock"): true} {
		f, err := w.open(path, socket)
		if assert.NoError(t, err, "the control: %s", path) {
			_ = f.Close()
		}
	}
	_, err = w.open(filepath.Join(beside, "own.sock"), false)
	assert.ErrorContains(t, err, "not a folder")
	_, err = w.open(beside, true)
	assert.ErrorContains(t, err, "not a socket")
}

// The folder may be mounted at a second path, which no link tells. The test makes that in a namespace of
// its own.
func TestWall_SeesTheFolderBehindAMount(t *testing.T) {
	const inside = "ADAM_TEST_MOUNTS"
	if top := os.Getenv(inside); top != "" {
		w, err := newWall(filepath.Join(top, "bodies", "one"))
		require.NoError(t, err)
		for _, path := range []string{"second", "holder", "of-one"} {
			_, err := w.open(filepath.Join(top, path), false)
			assert.ErrorIs(t, err, errBodies, path)
		}
		f, err := w.open(filepath.Join(top, "of-other"), false)
		require.NoError(t, err, "the control: another folder that is mounted twice")
		require.NoError(t, f.Close())
		return
	}
	t.Parallel()
	top, err := filepath.EvalSymlinks(t.TempDir())
	require.NoError(t, err)
	for _, folder := range []string{"bodies/one", "second", "holder/deep", "of-one", "other", "of-other"} {
		require.NoError(t, os.MkdirAll(filepath.Join(top, folder), 0o700))
	}
	self, err := os.Executable()
	require.NoError(t, err)
	cmd := exec.Command("unshare", "-Urm", "sh", "-ec",
		`mount --bind "$1/bodies" "$1/second"; mount --bind "$1/bodies" "$1/holder/deep"; mount --bind "$1/bodies/one" "$1/of-one"
mount --bind "$1/other" "$1/of-other"; exec "$2" -test.run '^TestWall_SeesTheFolderBehindAMount$' -test.v`, "sh", top, self)
	cmd.Env = append(os.Environ(), inside+"="+top)
	out, err := cmd.CombinedOutput()
	require.NoError(t, err, "%s", out)
	assert.Contains(t, string(out), "--- PASS: TestWall_SeesTheFolderBehindAMount")
}

func TestWall_KeepsThePlaceOfTheLaunchersProgram(t *testing.T) {
	t.Parallel()
	top, err := filepath.EvalSymlinks(t.TempDir())
	require.NoError(t, err)
	bodies, bin, other := filepath.Join(top, "bodies"), filepath.Join(top, "code", "bin"), filepath.Join(top, "code", "other")
	for _, folder := range []string{bodies, bin, other} {
		require.NoError(t, os.MkdirAll(folder, 0o700))
	}
	w := wall{bodies: bodies, named: bodies}
	place := filepath.Join(bin, "adam-launcher")
	programs := []program{{Of: "another", Names: []string{"/usr/bin/env"}}, {Of: "the launcher", Names: []string{place}}}
	// Also while an update has it moved away.
	for range 2 {
		for path, writable := range map[string]bool{filepath.Join(top, "code"): false, bin: false, other: true} {
			f, err := w.openFolder(path, false, programs)
			require.NoError(t, err)
			require.NoError(t, f.Close())
			f, err = w.openFolder(path, true, programs)
			assert.Equal(t, writable, err == nil, "%s: %v", path, err)
			if err == nil {
				require.NoError(t, f.Close())
			}
		}
		require.NoError(t, os.WriteFile(place, nil, 0o700))
	}
}

func TestTrail(t *testing.T) {
	t.Parallel()
	top, err := filepath.EvalSymlinks(t.TempDir())
	require.NoError(t, err)
	in := func(path string) string { return filepath.Join(top, path) }
	for _, folder := range []string{"real/bin", "a/b"} {
		require.NoError(t, os.MkdirAll(in(folder), 0o700))
	}
	require.NoError(t, os.WriteFile(in("real/bin/p"), nil, 0o700))
	for name, to := range map[string]string{"a/absolute": in("real"), "a/b/relative": "../absolute/bin/p", "a/gone": "nowhere/p", "a/loop": "loop"} {
		require.NoError(t, os.Symlink(to, in(name)))
	}
	for name, want := range map[string][]string{
		"real/bin/p":       {"real/bin/p"},
		"a/absolute/bin/p": {"a/absolute", "real/bin/p"},
		"a/b/relative":     {"a/b/relative", "a/b", "a/absolute", "real/bin/p"},
		"a/gone":           {"a/gone", "a/nowhere"},
	} {
		steps, err := trail(in(name))
		require.NoError(t, err)
		var places []string
		for _, s := range steps {
			places = append(places, s.path)
			info, err := os.Lstat(s.path)
			assert.Equal(t, err == nil && info.Mode().Type() == os.ModeSymlink, s.link, s.path)
		}
		for i := range want {
			want[i] = in(want[i])
		}
		assert.Equal(t, want, places, name)
	}
	_, err = trail(in("a/loop"))
	assert.Error(t, err)
}

func TestCheckTargets(t *testing.T) {
	t.Parallel()
	folder := func(targets ...string) []*corev1alpha1.Folder {
		var out []*corev1alpha1.Folder
		for _, target := range targets {
			out = append(out, &corev1alpha1.Folder{Target: target})
		}
		return out
	}
	w := wall{bodies: "/data/bodies", named: "/link/bodies"}
	const program = "/work-3/bin/plugin"
	for _, good := range [][]*corev1alpha1.Folder{folder("/work"), folder("/work", "/work-2"), folder("/tmp/x"), folder("/home/other"), folder("/work-3/other")} {
		assert.NoError(t, w.checkTargets(good, program), "%v", good)
	}
	for _, bad := range [][]*corev1alpha1.Folder{
		folder(""), folder("work"), folder("/work/"), folder("/work/../etc"), folder("/"), folder("/etc"), folder("/etc/x"), folder("/usr/lib"), folder("/proc"),
		folder("/run"), folder("/run/adam"), folder("/run/adam/boxes"), folder("/tmp"), folder("/home"), folder("/home/agent"), folder("/home/agent/x"),
		folder("/work", "/work"), folder("/work", "/work/in"), folder("/work/in", "/work"),
		folder("/work-3"), folder("/work-3/bin/plugin"), folder("/data"), folder("/data/bodies/one"), folder("/link"),
	} {
		assert.Error(t, w.checkTargets(bad, program), "%v", bad)
	}
}

func TestTrimLog_KeepsTheLimit(t *testing.T) {
	t.Parallel()
	path := filepath.Join(t.TempDir(), "one.log")
	plugin, err := os.OpenFile(path, os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
	require.NoError(t, err)
	defer plugin.Close()
	sizes := func() (now, before int64) {
		for p, size := range map[string]*int64{path: &now, path + ".1": &before} {
			if info, err := os.Stat(p); err == nil {
				*size = info.Size()
			}
		}
		return now, before
	}
	require.NoError(t, plugin.Truncate(maxLog))
	require.NoError(t, trimLog(path))
	now, before := sizes()
	assert.Equal(t, [2]int64{maxLog, 0}, [2]int64{now, before}, "the control: at the limit it stays")

	require.NoError(t, plugin.Truncate(3*maxLog))
	_, err = plugin.WriteString("the last line\n")
	require.NoError(t, err)
	require.NoError(t, trimLog(path))
	now, before = sizes()
	assert.Equal(t, [2]int64{0, maxLog}, [2]int64{now, before})
	kept, err := os.ReadFile(path + ".1")
	require.NoError(t, err)
	assert.Equal(t, "the last line\n", string(kept[len(kept)-14:]))
	_, err = plugin.WriteString("more")
	require.NoError(t, err)
	now, _ = sizes()
	assert.Equal(t, int64(4), now, "what comes next is at the beginning")
}

func TestDropForgotten(t *testing.T) {
	t.Parallel()
	l := &service{at: folders{t.TempDir()}}
	for _, folder := range []string{l.at.boxes(), l.at.outputs(), l.at.forgotten()} {
		require.NoError(t, os.MkdirAll(folder, 0o700))
	}
	now := time.Now()
	add := func(key string, gone time.Duration, size int64) {
		require.NoError(t, os.WriteFile(filepath.Join(l.at.outputs(), key+".1.log"), nil, 0o600))
		require.NoError(t, os.Truncate(filepath.Join(l.at.outputs(), key+".1.log"), size))
		if gone == 0 {
			require.NoError(t, os.MkdirAll(filepath.Join(l.at.boxes(), key, "1"), 0o700))
			return
		}
		text, err := kept{At: now.Add(-gone).Unix(), Sent: map[uint32]keptState{1: {Phase: box.Ended}}}.text()
		require.NoError(t, err)
		require.NoError(t, os.Symlink(text, l.entry(key)))
	}
	add("kept", 0, 2*keptOutput)
	add("new", time.Hour, keptOutput/2)
	add("middle", 2*time.Hour, keptOutput/2)
	add("large", 3*time.Hour, keptOutput/2)
	add("old", DefaultKeptFor+time.Hour, 1)
	require.NoError(t, l.dropForgotten(now))
	for key, want := range map[string][2]bool{"kept": {true, true}, "new": {true, true}, "middle": {true, true}, "large": {true, false}, "old": {false, false}} {
		_, folder := os.Stat(filepath.Join(l.at.boxes(), key))
		_, output := os.Stat(filepath.Join(l.at.outputs(), key+".1.log"))
		assert.Equal(t, want, [2]bool{folder == nil || l.isForgotten(key), output == nil}, key)
	}
}

// A body whose folder is of the layout before, or that a kill left between two writes, goes on.
func TestDropForgotten_GoesOnWithWhatItFinds(t *testing.T) {
	t.Parallel()
	l := &service{at: folders{t.TempDir()}, config: Config{Log: slog.Default()}}
	for _, folder := range []string{l.at.boxes(), l.at.outputs(), l.at.forgotten()} {
		require.NoError(t, os.MkdirAll(folder, 0o700))
	}
	now := time.Now()
	ended := func(key string) box.Record {
		require.NoError(t, os.Mkdir(filepath.Join(l.at.boxes(), key), 0o700))
		record, err := box.Make(filepath.Join(l.at.boxes(), key, "1"))
		require.NoError(t, err)
		_, err = record.Settle(box.CauseCancelled, "stopped")
		require.NoError(t, err)
		return record
	}
	mark := func(key string, gone time.Duration) {
		path := filepath.Join(l.at.boxes(), key, forgottenMark)
		require.NoError(t, os.WriteFile(path, nil, 0o600))
		require.NoError(t, os.Chtimes(path, now.Add(-gone), now.Add(-gone)))
	}
	ended("before")
	mark("before", time.Hour)
	// Cut short while its folder was made, after the action was forgotten.
	ended("cut")
	require.NoError(t, os.Mkdir(filepath.Join(l.at.boxes(), "cut", "2"), 0o700))
	mark("cut", time.Hour)
	// Killed between the entry and the removal of the folder.
	ended("between")
	require.NoError(t, l.keep("between", now))
	// Killed after the folder got its other name.
	require.NoError(t, os.MkdirAll(filepath.Join(l.at.boxes(), dropped+"half", "1"), 0o700))
	require.NoError(t, os.Symlink(`{"a":1,"s":{}}`, l.entry("long-ago")))

	require.NoError(t, l.dropForgotten(now))

	left, err := os.ReadDir(l.at.boxes())
	require.NoError(t, err)
	assert.Empty(t, left)
	for _, key := range []string{"before", "cut", "between"} {
		state, ok, err := l.forgottenState(boxName{key: key, sending: 1}, box.CauseAsked, "asked")
		require.NoError(t, err)
		require.True(t, ok, key)
		assert.Equal(t, "stopped", state.GetNotStarted().GetReason(), key)
	}
	before, _, err := l.readKept("before")
	require.NoError(t, err)
	assert.Equal(t, now.Add(-time.Hour).Unix(), before.At, "its time goes on")
	assert.False(t, l.isForgotten("long-ago"))
}

func TestKept_ATextThatDoesNotFitLosesItsSentences(t *testing.T) {
	t.Parallel()
	k := kept{At: 1, Sent: map[uint32]keptState{}}
	for number := range uint32(12) {
		k.Sent[number+1] = keptState{Phase: box.NotStarted, Cause: box.CauseOther, Reason: strings.Repeat("r", 500)}
	}
	text, err := k.text()
	require.NoError(t, err)
	assert.LessOrEqual(t, len(text), mostKept)
	require.NoError(t, os.Symlink(text, filepath.Join(t.TempDir(), "entry")))
}

func TestKept_TheUsualOneTakesNoBlockOfItsOwn(t *testing.T) {
	t.Parallel()
	text, err := kept{At: time.Now().Unix(), Sent: map[uint32]keptState{1: keptOf(box.State{Phase: box.Ended, End: box.End{How: box.Exited}})}}.text()
	require.NoError(t, err)
	// ext4 keeps the target of a link of up to 59 bytes in the inode.
	assert.Less(t, len(text), 60, text)
}
