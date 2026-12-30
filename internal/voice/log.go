package voice

import (
	"encoding/json"
	"fmt"
	"time"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// log is what the brain keeps with the core: which inputs and ends it is done with, and what the
// model used. A conversation is not kept.
type log struct {
	// next is the number of the next record.
	next uint64
	// use is the last use that is written down.
	use *useEntry
	// partial is the part of a record that has come so far.
	partial []byte

	// finished, settled and uses are to be written down.
	finished []uint64
	settled  []string
	uses     []Use

	// writing is what the core has not answered yet.
	writing *writing
	// full says that the disk had no room for it, and againAt when it goes out again.
	full    bool
	againAt time.Time
	refused int
	// since is how many records no snapshot stands for.
	since int
}

type writing struct {
	message *pluginv1.StateWrite
	entry   entry
}

// entry is a record, and a snapshot too: the last use of the records it stands for.
type entry struct {
	Use *useEntry `json:"use,omitempty"`
}

type useEntry struct {
	Call      string `json:"call"`
	Model     string `json:"model"`
	Input     uint64 `json:"input"`
	CacheRead uint64 `json:"cache_read"`
	Output    uint64 `json:"output"`
}

// load takes a part of the snapshot or of a record.
func (l *log) load(part *pluginv1.StatePart) error {
	l.partial = append(l.partial, part.GetData()...)
	if !part.GetLast() {
		return nil
	}
	loaded := entry{}
	if err := json.Unmarshal(l.partial, &loaded); err != nil {
		return fmt.Errorf("%w: %w", ErrDamagedLog, err)
	}
	l.partial = nil
	if loaded.Use != nil {
		l.use = loaded.Use
	}
	return nil
}

// writeLog writes down what there is, one write at a time.
func (s *service) writeLog(now time.Time) error {
	l := &s.log
	if l.writing != nil {
		if !l.full || now.Before(l.againAt) {
			return nil
		}
		return s.sendWrite()
	}
	message := &pluginv1.StateWrite{}
	written := entry{}
	switch {
	case l.since >= snapshotEvery:
		written.Use = l.use
		message.What = &pluginv1.StateWrite_SnapshotUpTo{SnapshotUpTo: l.next - 1}
	case len(l.finished) > 0 || len(l.settled) > 0 || len(l.uses) > 0:
		if len(l.uses) > 0 {
			use := l.uses[0]
			l.uses = l.uses[1:]
			written.Use = &useEntry{
				Call: fmt.Sprintf("%s%d", s.prefix, l.next), Model: s.model.GetName(),
				Input: use.Input, CacheRead: use.CacheRead, Output: use.Output,
			}
		}
		message.What = &pluginv1.StateWrite_Record{Record: l.next}
		message.HeldInputs, message.SettledKeys = l.finished, l.settled
		l.finished, l.settled = nil, nil
	default:
		return nil
	}
	data, err := json.Marshal(written)
	if err != nil {
		return fmt.Errorf("encode a record: %w", err)
	}
	message.Part = &pluginv1.StatePart{Data: data, Last: true}
	l.writing = &writing{message: message, entry: written}
	return s.sendWrite()
}

func (s *service) sendWrite() error {
	s.log.againAt = time.Time{}
	return s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_StateWrite{StateWrite: s.log.writing.message}})
}

func (s *service) onStored() error {
	l := &s.log
	stored := l.writing
	if stored == nil {
		return nil
	}
	l.writing, l.full, l.refused = nil, false, 0
	if stored.message.GetSnapshotUpTo() > 0 {
		l.since = 0
		return nil
	}
	l.next++
	l.since++
	if stored.entry.Use == nil {
		return nil
	}
	l.use = stored.entry.Use
	return s.reportUse(l.use)
}

// onStateRefused waits for room on the disk, and neither hears nor speaks meanwhile.
func (s *service) onStateRefused(m *pluginv1.StateRefused) error {
	if m.GetRefusal() != pluginv1.StateRefusal_STATE_REFUSAL_DISK_FULL {
		return fmt.Errorf("%w: %s", ErrStateRefused, m.GetReason())
	}
	s.log.refused++
	s.log.againAt = time.Now().Add(s.backoff(s.log.refused))
	if s.log.full {
		return nil
	}
	s.log.full = true
	return s.fallSilent()
}

// reportUse is said again after a restart, since the last one may not have come: the core counts a
// call once.
func (s *service) reportUse(use *useEntry) error {
	return s.send(&pluginv1.PluginToCore{Message: &pluginv1.PluginToCore_ModelUseReport{ModelUseReport: &pluginv1.ModelUseReport{Use: &corev1.ModelUse{
		Model: use.Model, InputTokens: use.Input, CacheReadTokens: use.CacheRead, OutputTokens: use.Output, Call: use.Call,
	}}}})
}
