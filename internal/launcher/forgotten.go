package launcher

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"time"

	"github.com/garamsh/adam/internal/launcher/box"
	"github.com/garamsh/adam/internal/launcher/stop"
)

// mostKept is how long the text of an entry may be, which is the most a symbolic link holds.
const mostKept = 4000

// kept is all that stays of a forgotten action: its name is refused and a late question about one of
// its sendings is answered from it. It is the target of a symbolic link, so that it is made whole by
// one write and takes no block of its own when it is short.
type kept struct {
	// At is when the action was forgotten, in seconds since 1970.
	At int64 `json:"a"`
	// Sent has the last state of each sending.
	Sent map[uint32]keptState `json:"s"`
}

// keptState is the part of a box.State that is over for good.
type keptState struct {
	Phase   box.Phase `json:"p"`
	How     box.How   `json:"h,omitempty"`
	Code    int32     `json:"c,omitempty"`
	Cause   box.Cause `json:"n,omitempty"`
	Reason  string    `json:"r,omitempty"`
	Dropped uint64    `json:"d,omitempty"`
	Why     string    `json:"w,omitempty"`
}

func keptOf(s box.State) keptState {
	return keptState{Phase: s.Phase, How: s.End.How, Code: s.End.Code, Cause: s.Cause, Reason: s.Reason, Dropped: s.Dropped, Why: s.Why}
}

func (s keptState) state() box.State {
	return box.State{Phase: s.Phase, End: box.End{How: s.How, Code: s.Code}, Cause: s.Cause, Reason: s.Reason, Dropped: s.Dropped, Why: s.Why}
}

func (k kept) text() (string, error) {
	b, err := json.Marshal(k)
	if err != nil {
		return "", err
	}
	if len(b) <= mostKept {
		return string(b), nil
	}
	// The sentences are the only long part, and the cause says enough without them.
	short := kept{At: k.At, Sent: make(map[uint32]keptState, len(k.Sent))}
	for number, state := range k.Sent {
		state.Reason, state.Why = "", ""
		short.Sent[number] = state
	}
	b, err = json.Marshal(short)
	return string(b), err
}

func (l *service) entry(key string) string { return filepath.Join(l.at.forgotten(), key) }

// isForgotten reports whether the name of an action is refused for having been forgotten.
func (l *service) isForgotten(key string) bool {
	_, err := os.Lstat(l.entry(key))
	return err == nil
}

// readKept returns the entry of a forgotten action, and false when there is none.
func (l *service) readKept(key string) (kept, bool, error) {
	text, err := os.Readlink(l.entry(key))
	if errors.Is(err, fs.ErrNotExist) {
		return kept{}, false, nil
	}
	if err != nil {
		return kept{}, false, err
	}
	var k kept
	if err := json.Unmarshal([]byte(text), &k); err != nil {
		// The name stays refused, and what became of it cannot be told.
		return kept{}, true, fmt.Errorf("read what is kept of %s: %w", key, err)
	}
	return k, true, nil
}

// keep writes the entry of an action whose sendings have all ended. The caller holds boxesMu and brings
// the folder of the entries to the disk before it removes anything.
func (l *service) keep(key string, at time.Time) error {
	names, err := l.sendings(key)
	if err != nil {
		return err
	}
	k := kept{At: at.Unix(), Sent: map[uint32]keptState{}}
	for _, n := range names.list {
		state, err := l.record(n).State()
		if err != nil {
			return err
		}
		// What runs would go on without anyone who could still find it.
		if state.Phase == box.Running || state.Phase == box.Waiting {
			return fmt.Errorf("the box %s has not ended", n.output())
		}
		k.Sent[n.sending] = keptOf(state)
	}
	text, err := k.text()
	if err != nil {
		return err
	}
	if err := os.Symlink(text, l.entry(key)); err != nil && !errors.Is(err, fs.ErrExist) {
		return err
	}
	return nil
}

// fold removes the folders of actions that have an entry, and their outputs that are empty. A folder in
// which a supervisor still lives is left for a later look. The caller holds boxesMu.
func (l *service) fold(keys []string) error {
	var gone []string
	for _, key := range keys {
		names, err := l.sendings(key)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		lives := false
		for _, n := range names.list {
			pid, err := l.record(n).Supervisor()
			if err != nil {
				return err
			}
			lives = lives || pid != 0
		}
		if lives {
			continue
		}
		for _, n := range names.list {
			path := filepath.Join(l.at.outputs(), n.output())
			if info, err := os.Stat(path); err == nil && info.Size() == 0 {
				if err := os.Remove(path); err != nil {
					return err
				}
			}
		}
		// First under another name, so that a crash leaves no part of it that looks like a box.
		stop.At("fold.before")
		away := filepath.Join(l.at.boxes(), dropped+key)
		if err := os.Rename(filepath.Join(l.at.boxes(), key), away); err != nil {
			return err
		}
		gone = append(gone, away)
	}
	if len(gone) == 0 {
		return nil
	}
	if err := syncFolder(l.at.boxes()); err != nil {
		return err
	}
	stop.At("fold-name.after")
	for _, away := range gone {
		if err := os.RemoveAll(away); err != nil {
			return err
		}
	}
	stop.At("fold.after")
	return nil
}

// forgottenKeys returns the actions that have an entry and whose keys begin with this.
func (l *service) forgottenKeys(prefix string) ([]string, error) {
	return namesWith(l.at.forgotten(), prefix)
}

// sendings returns the sendings that the entry of an action names.
func (k kept) sendings(key string) []boxName {
	out := make([]boxName, 0, len(k.Sent))
	for number := range k.Sent {
		out = append(out, boxName{key: key, sending: number})
	}
	return out
}

// old is the file that an earlier layout put into the folder of a forgotten action, with the time of
// the forgetting as its own.
func (l *service) old(key string) (time.Time, bool) {
	info, err := os.Stat(filepath.Join(l.at.boxes(), key, forgottenMark))
	if err != nil {
		return time.Time{}, false
	}
	return info.ModTime(), true
}
