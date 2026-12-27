package brain_test

import (
	"encoding/json"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

const file = "/work/f"

func edit(old, replacement string, all bool) use {
	args, _ := json.Marshal(map[string]any{"path": file, "old": old, "new": replacement, "all": all})
	return use{"edit", string(args)}
}

func write(content string) use {
	args, _ := json.Marshal(map[string]any{"path": file, "content": content})
	return use{"write", string(args)}
}

var read = use{"read", `{"path":"/work/f"}`}

func TestServiceRunChangesFiles(t *testing.T) {
	t.Parallel()
	for name, test := range map[string]struct {
		before string
		absent bool
		uses   []use
		// arrange changes the world before the brain starts.
		arrange func(w *world)
		after   string
		told    string
	}{
		"tabs count": {
			before: "a\n\tb\n", uses: []use{edit("\tb", "\tc", false)}, after: "a\n\tc\n", told: "+\tc",
		},
		"spaces are not tabs": {
			before: "a\n\tb\n", uses: []use{edit("    b", "c", false)}, after: "a\n\tb\n", told: "The nearest lines are",
		},
		"CRLF stays": {
			before: "a\r\nb\r\n", uses: []use{edit("a\nb", "a\nc", false)}, after: "a\r\nc\r\n",
		},
		"CRLF stays in a whole write": {
			before: "a\r\nb\r\n", uses: []use{read, write("x\ny\n")}, after: "x\r\ny\r\n",
		},
		"no newline at the end": {
			before: "a\nb", uses: []use{edit("b", "c", false)}, after: "a\nc",
		},
		"a match at both ends": {
			before: "x middle x", uses: []use{edit("x", "y", true)}, after: "y middle y",
		},
		"two matches": {
			before: "x\nother\nx\n", uses: []use{edit("x", "y", false)}, after: "x\nother\nx\n", told: "2 times, at lines 1, 3",
		},
		"no write right": {
			before: "a", uses: []use{edit("a", "b", false)}, after: "a", told: "there is no right to do this",
			arrange: func(w *world) { w.noWrite[file] = true },
		},
		"a new file": {
			absent: true, uses: []use{write("new\n")}, after: "new\n", told: "created /work/f",
		},
		"a new file where one is already": {
			before: "old", uses: []use{write("new")}, after: "old", told: "you have not read it",
		},
		"a new file that someone else made meanwhile": {
			absent: true, uses: []use{write("new")}, after: "theirs", told: "the file has changed meanwhile",
			arrange: func(w *world) { w.onSend["read "+file] = func() { w.files[file] = "theirs" } },
		},
		"a path through a link": {
			before: "a", uses: []use{edit("a", "b", false)}, after: "a", told: "a symbolic link, which leads to /elsewhere",
			arrange: func(w *world) { w.links[file] = "/elsewhere" },
		},
		"a file changed in between": {
			before: "a", uses: []use{edit("a", "b", false)}, after: "a and theirs", told: "the file has changed meanwhile",
			arrange: func(w *world) { w.onSend["read "+file] = func() { w.files[file] = "a and theirs" } },
		},
		"a kill between the write and its answer": {
			before: "a\n", uses: []use{edit("a", "aa", false)}, after: "aa\n", told: "+aa",
			arrange: func(w *world) { w.onSend["write "+file] = w.kill },
		},
		"a write that ended uncertain and did not happen is sent again": {
			before: "a\n", uses: []use{edit("a", "b", false)}, after: "b\n", told: "+b",
			arrange: func(w *world) { w.lost[file] = true },
		},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := newWorld(t)
			if !test.absent {
				w.files[file] = test.before
			}
			if test.arrange != nil {
				test.arrange(w)
			}
			script := []reply{}
			for _, u := range test.uses {
				script = append(script, calls(u))
			}
			m := newModel(append(script, text("done"))...)
			w.say("change the file")
			w.run(m, settings(), w.saidTimes(1))

			assert.Equal(t, test.after, w.files[file])
			if test.told != "" {
				encoded, err := json.Marshal(test.told)
				require.NoError(t, err)
				assert.True(t, requestsHold(m, string(encoded[1:len(encoded)-1])), "the model was not told %q:\n%s", test.told, m.last(t))
			}
		})
	}
}

func TestServiceRunSaysToReadAgainAfterThreeFailedEdits(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.files[file] = "a"
	m := newModel(calls(edit("x", "y", false)), calls(edit("z", "y", false)), calls(edit("q", "y", false)), text("done"))
	w.say("change the file")
	w.run(m, settings(), w.saidTimes(1))

	assert.True(t, requestsHold(m, "failed to be edited several times in a row"))
}

func TestServiceRunGivesAPartOfALargeFile(t *testing.T) {
	t.Parallel()
	w := newWorld(t)
	w.files[file] = string(make([]byte, 40_000))
	m := newModel(calls(read), text("done"))
	w.say("read it")
	w.run(m, settings(), w.saidTimes(1))

	assert.True(t, requestsHold(m, "bytes 0 to 30000 of 40000; read on from offset 30000"))
}
