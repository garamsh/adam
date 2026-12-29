//go:build unix

package files_test

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/sandbox/files"
	filesv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

const (
	notFound     = filesv1alpha1.FailureReason_FAILURE_REASON_NOT_FOUND
	wrongType    = filesv1alpha1.FailureReason_FAILURE_REASON_WRONG_TYPE
	otherContent = filesv1alpha1.FailureReason_FAILURE_REASON_OTHER_CONTENT
	link         = filesv1alpha1.FailureReason_FAILURE_REASON_LINK
	noRight      = filesv1alpha1.FailureReason_FAILURE_REASON_NO_RIGHT
)

// desk is a unit with a folder, a folder that is only read inside the first, and one beside it that the
// unit was not given.
type desk struct {
	*files.Files
	top, work, shared, outputs, outside string
}

func newDesk(t *testing.T) desk {
	t.Helper()
	top, err := filepath.EvalSymlinks(t.TempDir())
	require.NoError(t, err)
	d := desk{top: top, work: top + "/work", shared: top + "/work/shared", outputs: top + "/outputs", outside: top + "/work-beside"}
	for _, folder := range []string{d.shared, d.outputs, d.outside} {
		require.NoError(t, os.MkdirAll(folder, 0o755))
		put(t, folder+"/f", "there")
	}
	d.Files = files.New(&launcherv1alpha1.Unit{Folder: d.work, Outputs: d.outputs, Folders: []*launcherv1alpha1.UnitFolder{
		{Target: d.work, Writable: true}, {Target: d.shared},
	}})
	return d
}

func put(t testing.TB, path, content string) {
	t.Helper()
	require.NoError(t, os.WriteFile(path, []byte(content), 0o644))
}

func holds(t testing.TB, path string) string {
	t.Helper()
	b, err := os.ReadFile(path)
	require.NoError(t, err)
	return string(b)
}

func digest(content string) []byte {
	d := sha256.Sum256([]byte(content))
	return d[:]
}

func toNew(path, content string) *filesv1alpha1.Write {
	return &filesv1alpha1.Write{Path: path, From: &filesv1alpha1.Write_Absent{Absent: true}, To: digest(content), Content: []byte(content)}
}

func from(old string, w *filesv1alpha1.Write) *filesv1alpha1.Write {
	w.From = &filesv1alpha1.Write_Digest{Digest: digest(old)}
	return w
}

func reason(t testing.TB, err error) *filesv1alpha1.Failure {
	t.Helper()
	var failure *files.Failure
	require.ErrorAs(t, err, &failure)
	return failure.Detail
}

// every tries each action on a path and returns why each failed.
func (d desk) every(t testing.TB, path string) map[string]*filesv1alpha1.Failure {
	t.Helper()
	out := map[string]*filesv1alpha1.Failure{}
	_, err := d.Read(&filesv1alpha1.Read{Path: path})
	out["read"] = reason(t, err)
	_, err = d.Write("k", toNew(path, "new"))
	out["write"] = reason(t, err)
	_, err = d.Write("k", from("there", toNew(path, "new")))
	out["change"] = reason(t, err)
	_, err = d.Remove(&filesv1alpha1.Remove{Path: path, Digest: digest("there")})
	out["remove"] = reason(t, err)
	_, err = d.List(&filesv1alpha1.List{Path: path})
	out["list"] = reason(t, err)
	_, err = d.Search(&filesv1alpha1.Search{Path: path, Pattern: "**"})
	out["search"] = reason(t, err)
	return out
}

func TestFiles_ReachNothingOutsideTheFolders(t *testing.T) {
	d := newDesk(t)
	for _, path := range []string{
		d.outside + "/f", d.outside, "/", "/etc/passwd", "../work-beside/f", d.work + "/../work-beside/f", "x/../../work-beside/f", "./f", d.top, d.work + "/a\x00b",
	} {
		for action, failure := range d.every(t, path) {
			assert.Equal(t, noRight, failure.GetReason(), "%s %q", action, path)
		}
	}
	assert.Equal(t, "there", holds(t, d.outside+"/f"))
}

func TestFiles_PassNoLink(t *testing.T) {
	d := newDesk(t)
	put(t, d.work+"/real", "there")
	require.NoError(t, os.Mkdir(d.work+"/in", 0o755))
	for name, to := range map[string]string{
		"out-folder": d.outside, "out-file": d.outside + "/f", "up": "../work-beside", "in-file": "real", "in-folder": "in", "nowhere": "/not/there", "in/deep": "../../work-beside",
	} {
		require.NoError(t, os.Symlink(to, filepath.Join(d.work, name)))
	}
	for path, leadsTo := range map[string]string{
		"out-folder/f": d.outside, "out-file": d.outside + "/f", "up/f": d.outside, "in-file": d.work + "/real", "in-folder/x": d.work + "/in",
		"nowhere": "/not/there", "in/deep/f": d.outside, "in/deep/new/f": d.outside, "out-folder": d.outside,
	} {
		for action, failure := range d.every(t, path) {
			assert.Equal(t, link, failure.GetReason(), "%s %q", action, path)
			assert.Equal(t, leadsTo, failure.GetLeadsTo(), "%s %q", action, path)
		}
	}
	assert.Equal(t, "there", holds(t, d.outside+"/f"))
	assert.Equal(t, "there", holds(t, d.work+"/real"))
	for _, w := range []*filesv1alpha1.Write{toNew("in-file", "there"), from("there", toNew("in-file", "there"))} {
		_, err := d.Write("k", w)
		assert.Equal(t, link, reason(t, err).GetReason(), "also when it leads to the content that is wanted")
	}
	entries, err := os.ReadDir(d.outside)
	require.NoError(t, err)
	assert.Len(t, entries, 1)
	found, err := d.Search(&filesv1alpha1.Search{Path: d.work, Pattern: "**"})
	require.NoError(t, err)
	assert.Equal(t, []string{"real", "shared/f"}, found.GetPaths(), "a search follows no link")
}

func TestFiles_PassNoLinkThatIsMadeWhileTheyWork(t *testing.T) {
	d := newDesk(t)
	require.NoError(t, os.Mkdir(d.work+"/real", 0o755))
	put(t, d.work+"/real/f", "inside")
	put(t, d.outside+"/f", "outside")
	require.NoError(t, os.Symlink(d.outside, d.work+"/link"))
	require.NoError(t, os.Rename(d.work+"/real", d.work+"/at"))
	var stop atomic.Bool
	ended := make(chan struct{})
	go func() {
		defer close(ended)
		// A write that finds nothing at the name makes a folder there, which would stay in the way.
		put := func(name string) {
			for os.Rename(d.work+name, d.work+"/at") != nil {
				_ = os.RemoveAll(d.work + "/at")
			}
		}
		// A command that puts the link and the folder at the same name in turns.
		for !stop.Load() {
			_ = os.Rename(d.work+"/at", d.work+"/real")
			put("/link")
			_ = os.Rename(d.work+"/at", d.work+"/link")
			put("/real")
		}
	}()
	inside, refused := 0, 0
	// Past its 3000 reads it goes on until both cases were met, for a minute at most: a busy machine can
	// give the command the other half of every turn for longer than that.
	var until time.Time
	for n := 0; n < 3000 || ((inside == 0 || refused == 0) && time.Now().Before(until)); n++ {
		if n == 2999 {
			until = time.Now().Add(time.Minute)
		}
		end, err := d.Read(&filesv1alpha1.Read{Path: "at/f"})
		if err == nil {
			require.Equal(t, "inside", string(end.GetContent()))
			inside++
		} else {
			refused++
		}
		// Each write waits for the disk.
		if n%100 == 0 {
			_, _ = d.Write("k", toNew(fmt.Sprintf("at/new-%d", n), "x"))
		}
		_, _ = d.Remove(&filesv1alpha1.Remove{Path: "at/f", Digest: digest("outside")})
	}
	stop.Store(true)
	<-ended
	assert.NotZero(t, inside)
	assert.NotZero(t, refused, "the two were never exchanged at the right moment")
	entries, err := os.ReadDir(d.outside)
	require.NoError(t, err)
	assert.Len(t, entries, 1)
	assert.Equal(t, "outside", holds(t, d.outside+"/f"))
}

func TestFiles_ChangeNothingInAFolderThatIsOnlyRead(t *testing.T) {
	d := newDesk(t)
	for _, folder := range []string{d.shared, d.outputs} {
		end, err := d.Read(&filesv1alpha1.Read{Path: folder + "/f"})
		require.NoError(t, err)
		assert.Equal(t, "there", string(end.GetContent()))
		for _, try := range []func() error{
			func() error { _, err := d.Write("k", toNew(folder+"/new", "x")); return err },
			func() error { _, err := d.Write("k", toNew(folder+"/sub/new", "x")); return err },
			func() error { _, err := d.Write("k", from("there", toNew(folder+"/f", "x"))); return err },
			func() error { _, err := d.Write("k", from("there", toNew(folder+"/f", "there"))); return err },
			func() error {
				_, err := d.Remove(&filesv1alpha1.Remove{Path: folder + "/f", Digest: digest("there")})
				return err
			},
		} {
			assert.Equal(t, noRight, reason(t, try()).GetReason())
		}
		entries, err := os.ReadDir(folder)
		require.NoError(t, err)
		assert.Len(t, entries, 1)
	}
}

func TestFiles_Read(t *testing.T) {
	d := newDesk(t)
	big := strings.Repeat("0123456789", files.MaxContent/10+1)
	put(t, d.work+"/big", big)
	for _, tt := range []struct {
		offset, most uint64
		want         string
	}{
		{0, 0, big[:files.MaxContent]}, {3, 4, "3456"}, {uint64(len(big)) - 2, 0, big[len(big)-2:]}, {uint64(len(big)) + 5, 0, ""},
	} {
		end, err := d.Read(&filesv1alpha1.Read{Path: "big", Offset: tt.offset, MaxBytes: tt.most})
		require.NoError(t, err)
		assert.True(t, tt.want == string(end.GetContent()), "%d bytes from %d", tt.most, tt.offset)
		assert.Equal(t, digest(big), end.GetDigest())
		assert.Equal(t, uint64(len(big)), end.GetSize())
	}
	_, err := d.Read(&filesv1alpha1.Read{Path: "big", MaxBytes: files.MaxContent + 1})
	assert.Equal(t, filesv1alpha1.FailureReason_FAILURE_REASON_TOO_LARGE, reason(t, err).GetReason())
	_, err = d.Read(&filesv1alpha1.Read{Path: "none"})
	assert.Equal(t, notFound, reason(t, err).GetReason())
	_, err = d.Read(&filesv1alpha1.Read{Path: "big/f"})
	assert.Equal(t, wrongType, reason(t, err).GetReason())
	require.NoError(t, syscall.Mkfifo(d.work+"/pipe", 0o644))
	for _, path := range []string{"shared", "pipe", d.work} {
		_, err = d.Read(&filesv1alpha1.Read{Path: path})
		assert.Equal(t, wrongType, reason(t, err).GetReason(), path)
	}
}

// A read during a write may see it halfway, but what it gives and the digest are of the same bytes.
func TestFiles_ReadGivesTheDigestOfWhatItGives(t *testing.T) {
	d := newDesk(t)
	const size = 4 << 20
	contents := []string{strings.Repeat("a", size), strings.Repeat("b", size)}
	put(t, d.work+"/f", contents[0])
	var stop atomic.Bool
	ended := make(chan struct{})
	go func() {
		defer close(ended)
		file, err := os.OpenFile(d.work+"/f", os.O_WRONLY, 0)
		if err != nil {
			return
		}
		defer file.Close()
		for n := 1; !stop.Load(); n++ {
			// In place, so that a read can come while the file is half of each.
			_, _ = file.WriteAt([]byte(contents[n%2]), 0)
			time.Sleep(time.Duration(n%5) * 5 * time.Millisecond)
		}
	}()
	whole := 0
	for range 60 {
		if end, err := d.Read(&filesv1alpha1.Read{Path: "f"}); err == nil {
			whole++
			require.Equal(t, digest(string(end.GetContent())), end.GetDigest())
		}
	}
	stop.Store(true)
	<-ended
	assert.NotZero(t, whole)
}

// The file is left as a write of another leaves it halfway, which is what a read may see.
func TestFiles_WriteFromAHalfWrittenContentIsRefusedOnceTheWriteEnds(t *testing.T) {
	d := newDesk(t)
	put(t, d.work+"/f", "theirs, old")
	other, err := os.OpenFile(d.work+"/f", os.O_WRONLY, 0)
	require.NoError(t, err)
	defer other.Close()
	_, err = other.WriteAt([]byte("THEIRS"), 0)
	require.NoError(t, err)
	half, err := d.Read(&filesv1alpha1.Read{Path: "f"})
	require.NoError(t, err)
	require.Equal(t, "THEIRS, old", string(half.GetContent()))
	_, err = other.WriteAt([]byte("NEW"), 8)
	require.NoError(t, err)

	_, err = d.Write("k", from("THEIRS, old", toNew("f", "mine")))
	assert.Equal(t, otherContent, reason(t, err).GetReason())
	assert.Equal(t, "THEIRS, NEW", holds(t, d.work+"/f"))
	_, err = d.Write("k", from("THEIRS, NEW", toNew("f", "mine")))
	require.NoError(t, err, "from what is there it is written")
}

func TestFiles_Write(t *testing.T) {
	d := newDesk(t)
	end, err := d.Write("k", toNew("a/b/f", "one"))
	require.NoError(t, err)
	assert.False(t, end.GetWasThere())
	end, err = d.Write("k", toNew("a/b/f", "one"))
	require.NoError(t, err)
	assert.True(t, end.GetWasThere(), "the same write again")

	_, err = d.Write("k", toNew("a/b/f", "two"))
	assert.Equal(t, otherContent, reason(t, err).GetReason())
	assert.Equal(t, digest("one"), reason(t, err).GetDigest())
	_, err = d.Write("k", from("zero", toNew("a/b/f", "two")))
	assert.Equal(t, digest("one"), reason(t, err).GetDigest())
	for _, path := range []string{"a/none", "none/f"} {
		_, err = d.Write("k", from("one", toNew(path, "two")))
		assert.Equal(t, otherContent, reason(t, err).GetReason())
		assert.Empty(t, reason(t, err).GetDigest(), "nothing is there")
	}
	assert.NoDirExists(t, d.work+"/none")
	assert.Equal(t, "one", holds(t, d.work+"/a/b/f"))

	require.NoError(t, os.Chmod(d.work+"/a/b/f", 0o773))
	_, err = d.Write("k", from("one", toNew("a/b/f", "two")))
	require.NoError(t, err)
	assert.Equal(t, "two", holds(t, d.work+"/a/b/f"))
	info, err := os.Stat(d.work + "/a/b/f")
	require.NoError(t, err)
	assert.Equal(t, os.FileMode(0o773), info.Mode().Perm(), "the rights stay")
	require.NoError(t, os.Chmod(d.work+"/a/b/f", 0o444))
	_, err = d.Write("k", from("two", toNew("a/b/f", "three")))
	assert.Equal(t, noRight, reason(t, err).GetReason())

	_, err = d.Write("k", toNew("shared", "x"))
	assert.Equal(t, noRight, reason(t, err).GetReason())
	_, err = d.Write("k", toNew("a", "x"))
	assert.Equal(t, wrongType, reason(t, err).GetReason())
	entries, err := os.ReadDir(d.work + "/a/b")
	require.NoError(t, err)
	assert.Len(t, entries, 1, "nothing is left beside the file")
}

func TestFiles_WriteTakesUpWhatACrashLeft(t *testing.T) {
	d := newDesk(t)
	put(t, d.work+"/.adam-key", "half of")
	_, err := d.Write("key", toNew("f", "whole"))
	require.NoError(t, err)
	assert.Equal(t, "whole", holds(t, d.work+"/f"))
	assert.NoFileExists(t, d.work+"/.adam-key")
	// And not through a link that somebody put there.
	require.NoError(t, os.Symlink(d.outside+"/f", d.work+"/.adam-key"))
	_, err = d.Write("key", toNew("g", "whole"))
	require.NoError(t, err)
	assert.Equal(t, "there", holds(t, d.outside+"/f"))
}

func TestFiles_WriteRefusesWhatIsNotWhole(t *testing.T) {
	d := newDesk(t)
	for name, spoil := range map[string]func(*filesv1alpha1.Write){
		"another digest": func(w *filesv1alpha1.Write) { w.To = digest("other") },
		"absent false":   func(w *filesv1alpha1.Write) { w.From = &filesv1alpha1.Write_Absent{} },
		"nothing said":   func(w *filesv1alpha1.Write) { w.From = nil },
	} {
		w := toNew("f", "x")
		spoil(w)
		_, err := d.Write("k", w)
		var invalid files.InvalidError
		require.ErrorAs(t, err, &invalid, name)
	}
	assert.NoFileExists(t, d.work+"/f")
}

func TestFiles_WriteLosesNoOtherWrite(t *testing.T) {
	d := newDesk(t)
	put(t, d.work+"/f", "0")
	var stop atomic.Bool
	ended := make(chan struct{})
	made := 0
	go func() {
		defer close(ended)
		// A command that makes a new file only where none is, as a lock.
		for !stop.Load() {
			f, err := os.OpenFile(d.work+"/lock", os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o644)
			if err == nil {
				_, _ = f.WriteString("command")
				_ = f.Close()
				if b, _ := os.ReadFile(d.work + "/lock"); !bytes.Equal(b, []byte("command")) {
					made++
				}
				_ = os.Remove(d.work + "/lock")
			}
		}
	}()
	for range 40 {
		if _, err := d.Write("k", toNew("lock", "files")); err == nil {
			_ = os.Remove(d.work + "/lock")
		}
	}
	stop.Store(true)
	<-ended
	assert.Zero(t, made, "a file that the command had made was replaced")
}

func TestFiles_WriteLosesNoChangeThatComesWhileItWrites(t *testing.T) {
	d := newDesk(t)
	content := strings.Repeat("x", files.MaxContent)
	came := 0
	for range 20 {
		put(t, d.work+"/f", "one")
		ended := make(chan bool)
		go func() {
			size := func() int64 {
				info, err := os.Stat(d.work + "/.adam-k")
				if err != nil {
					return -1
				}
				return info.Size()
			}
			for start := time.Now(); size() < 0; {
				if time.Since(start) > 5*time.Second {
					ended <- false
					return
				}
			}
			err := os.WriteFile(d.work+"/f", []byte("command"), 0o644)
			// Then the new content was not whole yet, so the change came before the last look.
			now := size()
			ended <- err == nil && now >= 0 && now < files.MaxContent
		}()
		_, err := d.Write("k", from("one", toNew("f", content)))
		if <-ended {
			came++
			require.Equal(t, otherContent, reason(t, err).GetReason())
			require.Equal(t, "command", holds(t, d.work+"/f"))
		}
	}
	assert.NotZero(t, came)
}

func TestFiles_Remove(t *testing.T) {
	d := newDesk(t)
	put(t, d.work+"/f", "x")
	_, err := d.Remove(&filesv1alpha1.Remove{Path: "f", Digest: digest("y")})
	assert.Equal(t, digest("x"), reason(t, err).GetDigest())
	assert.FileExists(t, d.work+"/f")
	end, err := d.Remove(&filesv1alpha1.Remove{Path: "f", Digest: digest("x")})
	require.NoError(t, err)
	assert.False(t, end.GetWasGone())
	for _, path := range []string{"f", "none/f"} {
		end, err = d.Remove(&filesv1alpha1.Remove{Path: path, Digest: digest("x")})
		require.NoError(t, err)
		assert.True(t, end.GetWasGone())
	}
}

func TestFiles_SayNothingOfAFolderThatIsClosed(t *testing.T) {
	d := newDesk(t)
	closed := d.work + "/closed"
	require.NoError(t, os.MkdirAll(closed+"/in", 0o755))
	put(t, closed+"/f", "there")
	require.NoError(t, os.Chmod(closed, 0))
	defer func() { _ = os.Chmod(closed, 0o755) }()
	for _, path := range []string{"closed/f", "closed/none", "closed/in/none"} {
		for action, failure := range d.every(t, path) {
			assert.Equal(t, noRight, failure.GetReason(), "%s %s", action, path)
		}
	}
	require.NoError(t, os.Chmod(closed, 0o755))
	assert.Equal(t, "there", holds(t, closed+"/f"))
}

func TestFiles_ListAndSearch(t *testing.T) {
	d := newDesk(t)
	for _, path := range []string{"a.txt", "a/b.txt", "a/c/d.txt", "a/c/d.md", "a-b"} {
		require.NoError(t, os.MkdirAll(filepath.Dir(filepath.Join(d.work, path)), 0o755))
		put(t, filepath.Join(d.work, path), "four")
	}
	require.NoError(t, os.Symlink("a", d.work+"/link"))
	list, err := d.List(&filesv1alpha1.List{Path: d.work})
	require.NoError(t, err)
	var got []string
	for _, e := range list.GetEntries() {
		got = append(got, fmt.Sprintf("%s %s %d", strings.TrimPrefix(e.GetPath(), d.work+"/"), strings.TrimPrefix(e.GetType().String(), "ENTRY_TYPE_"), e.GetSize()))
	}
	assert.Equal(t, []string{"a FOLDER 0", "a-b FILE 4", "a.txt FILE 4", "link LINK 0", "shared FOLDER 0"}, got)
	assert.False(t, list.GetCut())

	for pattern, want := range map[string][]string{
		"**/*.txt": {"a.txt", "a/b.txt", "a/c/d.txt"}, "*.txt": {"a.txt"}, "a/*.txt": {"a/b.txt"}, "a/**": {"a/b.txt", "a/c/d.md", "a/c/d.txt"},
		"**": {"a-b", "a.txt", "a/b.txt", "a/c/d.md", "a/c/d.txt", "shared/f"}, "a?b": {"a-b"}, "a/c/d.??": {"a/c/d.md"}, "[a]*": nil, "a.txt": {"a.txt"},
	} {
		found, err := d.Search(&filesv1alpha1.Search{Path: d.work, Pattern: pattern})
		require.NoError(t, err)
		assert.Equal(t, want, found.GetPaths(), pattern)
		assert.False(t, found.GetCut())
	}
}

func TestFiles_ListAndSearchAreCut(t *testing.T) {
	d := newDesk(t)
	many := d.work + "/many"
	require.NoError(t, os.Mkdir(many, 0o755))
	for n := range 10_001 {
		f, err := os.Create(fmt.Sprintf("%s/%05d", many, n))
		require.NoError(t, err)
		require.NoError(t, f.Close())
	}
	list, err := d.List(&filesv1alpha1.List{Path: many})
	require.NoError(t, err)
	assert.Len(t, list.GetEntries(), 10_000)
	assert.True(t, list.GetCut())
	found, err := d.Search(&filesv1alpha1.Search{Path: many, Pattern: "*"})
	require.NoError(t, err)
	assert.Len(t, found.GetPaths(), 10_000)
	assert.Equal(t, "09999", found.GetPaths()[9_999])
	assert.True(t, found.GetCut())
	require.NoError(t, os.Remove(many+"/10000"))
	found, err = d.Search(&filesv1alpha1.Search{Path: many, Pattern: "*"})
	require.NoError(t, err)
	assert.False(t, found.GetCut())
}
