package launcher

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"time"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/box"
	"github.com/garamsh/adam/internal/launcher/stop"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

const (
	// keptFor is how long the name and the output of a forgotten command stay.
	keptFor = 7 * 24 * time.Hour
	// keptOutput is how many bytes of output of forgotten commands stay.
	keptOutput = 1 << 30
	// forgotten is the file in an action's folder that says when it was forgotten, by its own time.
	forgotten = "forgotten"
	// dropped begins the name of an action's folder that is being deleted. No key begins so.
	dropped = ".dropped-"
)

// boxName is a BoxName that was checked.
type boxName struct {
	key     string
	sending uint32
}

func parseBoxName(n *launcherv1alpha1.BoxName) (boxName, error) {
	if !repeatKey.MatchString(n.GetRepeatKey()) || n.GetSending() == 0 {
		return boxName{}, fmt.Errorf("%q with the number %d does not name a box", n.GetRepeatKey(), n.GetSending())
	}
	return boxName{key: n.GetRepeatKey(), sending: n.GetSending()}, nil
}

func (n boxName) proto() *launcherv1alpha1.BoxName {
	return &launcherv1alpha1.BoxName{RepeatKey: n.key, Sending: n.sending}
}

func (n boxName) output() string { return fmt.Sprintf("%s.%d.log", n.key, n.sending) }

func (l *service) record(n boxName) box.Record {
	return box.At(filepath.Join(l.at.boxes(), n.key, strconv.FormatUint(uint64(n.sending), 10)))
}

// take takes the name of a box on the disk. It returns ErrBoxExists when the name was used. The
// caller holds boxesMu.
func (l *service) take(n boxName) (box.Record, error) {
	folder := filepath.Join(l.at.boxes(), n.key)
	if err := os.Mkdir(folder, 0o700); err == nil {
		if err := syncFolder(l.at.boxes()); err != nil {
			return box.Record{}, err
		}
	} else if !errors.Is(err, fs.ErrExist) {
		return box.Record{}, err
	}
	return box.Make(l.record(n).Path())
}

func (l *service) OpenBox(open *launcherv1alpha1.OpenBox) (_ string, err error) {
	n, err := parseBoxName(open.GetName())
	if err != nil {
		return "", err
	}
	rules, given, err := l.commandsGiven()
	if err != nil {
		return "", err
	}
	defer func() {
		if err != nil {
			given.close()
		}
	}()
	if len(open.GetCommand()) == 0 || open.GetCommand()[0] == "" {
		return "", errors.New("no program is named")
	}
	folder := open.GetFolder()
	if folder == "" {
		folder = rules.GetFolders()[0].GetTarget()
	}
	if !filepath.IsAbs(folder) {
		return "", fmt.Errorf("%s: not an absolute path", folder)
	}
	environment, err := commandEnvironment(rules, open.GetEnvironment())
	if err != nil {
		return "", err
	}
	if open.GetStartWithin() == nil {
		return "", errors.New("it is not said until when the command may start")
	}
	// A time that is over already is one that ends at once: in a Spec, 0 is no limit.
	within := max(open.GetStartWithin().AsDuration(), 1)

	l.boxesMu.Lock()
	defer l.boxesMu.Unlock()
	if _, err := os.Stat(filepath.Join(l.at.boxes(), n.key, forgotten)); err == nil {
		return "", ErrBoxExists
	}
	// Before the limits, since those say that the name was not used.
	if _, err := os.Stat(l.record(n).Path()); err == nil {
		return "", ErrBoxExists
	}
	if err := l.checkRoom(); err != nil {
		return "", err
	}
	stop.At("box-name.before")
	record, err := l.take(n)
	if err != nil {
		return "", err
	}
	stop.Pass(l.at.body, record.Path())
	stop.At("box-name.after")
	spec := box.Spec{
		Command: open.GetCommand(), Environment: environment, Directory: folder, StartWithin: within,
		MaxOutput: open.GetMaxOutputBytes(), MaxMemory: rules.GetMaxMemoryBytes(), CPUWeight: rules.GetCpuWeight(),
	}
	// The name is taken, so from here on what goes wrong is the end of the box.
	go l.start(n, record, rules, given, spec)
	return outputsTarget + "/" + n.output(), nil
}

// checkRoom refuses a new box when too many run or too much output is kept. The caller holds boxesMu.
func (l *service) checkRoom() error {
	run, kept := 0, int64(0)
	err := l.eachBox(func(n boxName, record box.Record) error {
		// One that cannot be read now is no reason to refuse others.
		if state, err := record.State(); err == nil && state.Phase != box.Ended && state.Phase != box.NotStarted {
			run++
		}
		if info, err := os.Stat(filepath.Join(l.at.outputs(), n.output())); err == nil {
			kept += info.Size()
		}
		return nil
	})
	if err != nil {
		return err
	}
	if run >= l.config.MaxBoxes {
		return fmt.Errorf("%d commands run already, and no more may at the same time", run)
	}
	if kept >= l.config.MaxOutput {
		return fmt.Errorf("the outputs of the commands that are not forgotten have %d bytes, and no command starts from %d on", kept, l.config.MaxOutput)
	}
	return nil
}

func (l *service) start(n boxName, record box.Record, rules *corev1alpha1.Box, given *given, spec box.Spec) {
	defer given.close()
	if err := l.tryStart(n, record, rules, given, spec); err != nil {
		l.settled(n, record, box.CauseNoRoom, err.Error())
		return
	}
	stop.At("box-process.after")
}

func (l *service) tryStart(n boxName, record box.Record, rules *corev1alpha1.Box, given *given, spec box.Spec) error {
	opening, err := l.opening(commandsDoor)
	if err != nil {
		return err
	}
	m, err := l.commandMounts(rules, opening)
	if err != nil {
		return err
	}
	defer m.close()
	if err := given.check(m.sources); err != nil {
		return err
	}
	spec.Mounts, spec.Held = m.list, []*os.File{given.file}
	if opening != nil {
		spec.Gateway = gatewayTarget + "/" + opening.Socket
	}
	null, err := os.Open(os.DevNull)
	if err != nil {
		return err
	}
	defer null.Close()
	stop.At("output-file.before")
	output, err := os.OpenFile(filepath.Join(l.at.outputs(), n.output()), os.O_CREATE|os.O_EXCL|os.O_WRONLY|os.O_APPEND, 0o600)
	if err != nil {
		return err
	}
	defer output.Close()
	stop.At("output-file.after")
	spec.Inherit, spec.Output = []*os.File{null}, output
	return l.config.Maker.Start(record, spec, func() { l.boxStarted(n, record) }, func() {
		// Without a mark its supervisor did not come up.
		l.settled(n, record, box.CauseOther, "its box did not come up: "+record.Notes())
	})
}

// commandMounts is all that a command's box holds beside what every box has.
func (l *service) commandMounts(rules *corev1alpha1.Box, opening *Opening) (_ *mounts, err error) {
	m := &mounts{}
	defer func() {
		if err != nil {
			m.close()
		}
	}()
	m.addMachine()
	if err := l.addFolders(m, rules.GetFolders(), ""); err != nil {
		return nil, err
	}
	if err := m.addOpening(opening); err != nil {
		return nil, err
	}
	if err := errors.Join(m.addOwn(homeTarget, l.at.home(), true), m.addOwn(outputsTarget, l.at.outputs(), false)); err != nil {
		return nil, err
	}
	return m, nil
}

func (l *service) boxStarted(n boxName, record box.Record) {
	state, err := record.State()
	if err != nil {
		l.config.Log.Error("a command cannot be looked at", "key", n.key, "error", err)
		return
	}
	// Its end is told by the one that waits for it.
	if state.Phase == box.Running {
		l.tellBox(l.boxState(n, state))
	}
}

// settled tells the last state of a box, and makes sure that it is one.
func (l *service) settled(n boxName, record box.Record, cause box.Cause, reason string) {
	l.boxesMu.Lock()
	state, err := record.Settle(cause, reason)
	l.boxesMu.Unlock()
	if err != nil {
		l.config.Log.Error("the end of a command is not kept", "key", n.key, "error", err)
		return
	}
	l.tellBox(l.boxState(n, state))
}

func (l *service) LookAtBox(name *launcherv1alpha1.BoxName) (*launcherv1alpha1.BoxState, error) {
	return l.settle(name, box.CauseAsked, "it was asked about before it started")
}

// settle takes the name of a box if it is free, and the start mark if it is free.
func (l *service) settle(name *launcherv1alpha1.BoxName, cause box.Cause, reason string) (*launcherv1alpha1.BoxState, error) {
	n, err := parseBoxName(name)
	if err != nil {
		return nil, err
	}
	l.boxesMu.Lock()
	defer l.boxesMu.Unlock()
	stop.At("settled-name.before")
	record, err := l.take(n)
	stop.At("settled-name.after")
	if err != nil && !errors.Is(err, ErrBoxExists) {
		return nil, err
	}
	state, err := record.Settle(cause, reason)
	if err != nil {
		return nil, err
	}
	return l.boxState(n, state), nil
}

func (l *service) SignalBox(signal *launcherv1alpha1.SignalBox) (*launcherv1alpha1.BoxState, error) {
	n, err := parseBoxName(signal.GetName())
	if err != nil {
		return nil, err
	}
	if signal.GetSignal() < 1 || signal.GetSignal() > 64 {
		return nil, fmt.Errorf("%d is not a signal", signal.GetSignal())
	}
	record := l.record(n)
	if signal.GetWhy() != "" {
		state, err := l.settle(signal.GetName(), box.CauseCancelled, "it was stopped before it started: "+signal.GetWhy())
		if err != nil || state.GetNotStarted() != nil {
			return state, err
		}
	} else if _, err := os.Stat(record.Path()); errors.Is(err, fs.ErrNotExist) {
		return l.LookAtBox(signal.GetName())
	}
	l.boxesMu.Lock()
	defer l.boxesMu.Unlock()
	state, err := record.State()
	if err != nil {
		return nil, err
	}
	if state.Phase != box.Running {
		return l.boxState(n, state), nil
	}
	killAfter := time.Duration(signal.GetKillAfterMs()) * time.Millisecond
	if err := record.Signal(unix.Signal(signal.GetSignal()), killAfter, signal.GetWhy()); err != nil {
		return nil, err
	}
	if killAfter != 0 {
		time.AfterFunc(killAfter+lateKill, func() {
			if err := record.Kill(); err != nil {
				l.config.Log.Error("a command cannot be ended", "key", n.key, "error", err)
			}
		})
	}
	if state, err = record.State(); err != nil {
		return nil, err
	}
	return l.boxState(n, state), nil
}

func (l *service) ForgetBox(key string) error {
	if !repeatKey.MatchString(key) {
		return fmt.Errorf("%q does not name an action", key)
	}
	l.boxesMu.Lock()
	defer l.boxesMu.Unlock()
	folder := filepath.Join(l.at.boxes(), key)
	if _, err := os.Stat(folder); errors.Is(err, fs.ErrNotExist) {
		// Nothing was ever kept of it.
		return nil
	}
	if _, err := os.Stat(filepath.Join(folder, forgotten)); err == nil {
		return nil
	}
	names, err := l.sendings(key)
	if err != nil {
		return err
	}
	for _, n := range names.list {
		// What runs would go on without anyone who could still find it.
		if state, err := l.record(n).State(); err != nil {
			return err
		} else if state.Phase == box.Running || state.Phase == box.Waiting {
			return fmt.Errorf("the box %s has not ended", n.output())
		}
	}
	stop.At("forget.before")
	err = writeWhole(filepath.Join(folder, forgotten), nil)
	stop.At("forget.after")
	return err
}

func (l *service) Boxes() ([]*launcherv1alpha1.BoxState, error) {
	l.boxesMu.Lock()
	defer l.boxesMu.Unlock()
	var out []*launcherv1alpha1.BoxState
	err := l.eachBox(func(n boxName, record box.Record) error {
		state, err := record.State()
		if err == nil {
			out = append(out, l.boxState(n, state))
		}
		return err
	})
	return out, err
}

// eachBox calls do for every box that is not forgotten.
func (l *service) eachBox(do func(boxName, box.Record) error) error {
	keys, err := os.ReadDir(l.at.boxes())
	if err != nil {
		return err
	}
	for _, key := range keys {
		if strings.HasPrefix(key.Name(), dropped) {
			continue
		}
		names, err := l.sendings(key.Name())
		if err != nil {
			// The others are no worse for it.
			l.config.Log.Error("what is kept of an action cannot be read", "key", key.Name(), "error", err)
			continue
		}
		if names.forgotten != nil {
			continue
		}
		for _, n := range names.list {
			if err := do(n, l.record(n)); err != nil {
				return fmt.Errorf("the box %s: %w", n.output(), err)
			}
		}
	}
	return nil
}

type sendings struct {
	list []boxName
	// forgotten is when, nil when the action is not.
	forgotten *time.Time
}

func (l *service) sendings(key string) (sendings, error) {
	var out sendings
	entries, err := os.ReadDir(filepath.Join(l.at.boxes(), key))
	if err != nil {
		return out, err
	}
	for _, entry := range entries {
		if entry.Name() == forgotten {
			info, err := entry.Info()
			if err != nil {
				return out, err
			}
			when := info.ModTime()
			out.forgotten = &when
			continue
		}
		number, err := strconv.ParseUint(entry.Name(), 10, 32)
		if err != nil {
			continue
		}
		out.list = append(out.list, boxName{key: key, sending: uint32(number)})
	}
	return out, nil
}

// takeUpBoxes finds the commands of the launcher before this one, and follows those that may still run.
func (l *service) takeUpBoxes() error {
	return errors.Join(l.dropForgotten(time.Now()), l.eachBox(func(n boxName, record box.Record) error {
		var state box.State
		err := record.Repair()
		if err == nil {
			state, err = record.State()
		}
		if err != nil {
			l.config.Log.Error("a command cannot be taken up", "key", n.key, "error", err)
			return nil
		}
		if state.Phase == box.Ended || state.Phase == box.NotStarted {
			return nil
		}
		go func() {
			if err := record.Follow(func() { l.boxStarted(n, record) }); err != nil {
				l.config.Log.Error("a command is not watched", "key", n.key, "error", err)
				return
			}
			l.settled(n, record, box.CauseAsked, "the launcher ended before the command started")
		}()
		return nil
	}))
}

// dropForgotten deletes what was kept of forgotten commands for long enough, and the oldest of it when
// it is too much.
func (l *service) dropForgotten(now time.Time) error {
	l.boxesMu.Lock()
	defer l.boxesMu.Unlock()
	keys, err := os.ReadDir(l.at.boxes())
	if err != nil {
		return err
	}
	type output struct {
		path string
		size int64
		when time.Time
	}
	var outputs []output
	for _, key := range keys {
		if strings.HasPrefix(key.Name(), dropped) {
			if err := os.RemoveAll(filepath.Join(l.at.boxes(), key.Name())); err != nil {
				return err
			}
			continue
		}
		kept, err := l.sendings(key.Name())
		if err != nil {
			continue
		}
		if kept.forgotten == nil {
			continue
		}
		old := now.Sub(*kept.forgotten) >= keptFor
		for _, n := range kept.list {
			path := filepath.Join(l.at.outputs(), n.output())
			if old {
				if err := os.Remove(path); err != nil && !errors.Is(err, fs.ErrNotExist) {
					return err
				}
			} else if info, err := os.Stat(path); err == nil {
				outputs = append(outputs, output{path: path, size: info.Size(), when: *kept.forgotten})
			}
		}
		if old {
			stop.At("drop.before")
			// First under another name, so that a crash leaves no part of it that looks like a box.
			gone := filepath.Join(l.at.boxes(), dropped+key.Name())
			if err := errors.Join(os.Rename(filepath.Join(l.at.boxes(), key.Name()), gone), syncFolder(l.at.boxes())); err != nil {
				return err
			}
			stop.At("drop-name.after")
			if err := os.RemoveAll(gone); err != nil {
				return err
			}
			stop.At("drop.after")
		}
	}
	slices.SortFunc(outputs, func(a, b output) int { return b.when.Compare(a.when) })
	var total int64
	for _, o := range outputs {
		if total += o.size; total > keptOutput {
			if err := os.Remove(o.path); err != nil {
				return err
			}
		}
	}
	return nil
}

func (l *service) boxState(n boxName, state box.State) *launcherv1alpha1.BoxState {
	out := &launcherv1alpha1.BoxState{Name: n.proto(), DroppedBytes: state.Dropped, Why: state.Why}
	switch state.Phase {
	case box.Waiting:
		out.State = &launcherv1alpha1.BoxState_Waiting{Waiting: &launcherv1alpha1.BoxWaiting{}}
	case box.Running:
		out.State = &launcherv1alpha1.BoxState_Running{Running: &launcherv1alpha1.BoxRunning{}}
	case box.Ended:
		out.State = &launcherv1alpha1.BoxState_Ended{Ended: processEnd(state)}
	case box.NotStarted:
		out.State = &launcherv1alpha1.BoxState_NotStarted{NotStarted: &launcherv1alpha1.BoxNotStarted{Cause: cause(state.Cause), Reason: state.Reason}}
		return out
	default:
		panic(unsaid("the phase", state.Phase))
	}
	out.OutputPath = outputsTarget + "/" + n.output()
	if info, err := os.Stat(filepath.Join(l.at.outputs(), n.output())); err == nil {
		out.OutputBytes = uint64(info.Size())
	}
	return out
}

func cause(c box.Cause) launcherv1alpha1.NotStartedCause {
	switch c {
	case box.CauseOther:
		return launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_UNSPECIFIED
	case box.CauseAsked:
		return launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_ASKED
	case box.CauseCancelled:
		return launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_CANCELLED
	case box.CauseExpired:
		return launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_EXPIRED
	case box.CauseFolder:
		return launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_FOLDER
	case box.CauseNoRoom:
		return launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_NO_ROOM
	}
	panic(unsaid("the cause", c))
}
