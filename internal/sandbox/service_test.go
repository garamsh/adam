//go:build unix

package sandbox_test

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"log/slog"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/sandbox"
	commandv1beta1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1beta1"
	corev1beta1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1beta1"
	filesv1beta1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1beta1"
	launcherv1beta1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1beta1"
	pluginv1beta1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1beta1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

const patience = 20 * time.Second

// core plays the core: it gives the events and keeps what is sent.
type core struct {
	events chan *plugin.Event
	mu     sync.Mutex
	mail   []*pluginv1beta1.PluginToCore
	units  []*pluginv1beta1.RegisterUnit
	halts  []*pluginv1beta1.HaltDone
}

func (c *core) Next(ctx context.Context) (*plugin.Event, error) {
	select {
	case e := <-c.events:
		return e, nil
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

func (c *core) Send(m *pluginv1beta1.PluginToCore) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.mail = append(c.mail, m)
	return nil
}

func (c *core) Register(unit *pluginv1beta1.RegisterUnit) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.units = append(c.units, unit)
	return nil
}

func (c *core) HaltDone(epoch uint64, unconfirmed ...*corev1beta1.UnconfirmedStop) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.halts = append(c.halts, &pluginv1beta1.HaltDone{Epoch: epoch, Unconfirmed: unconfirmed})
	return nil
}

func (c *core) Kind(name string) *corev1beta1.KindVersion {
	return &corev1beta1.KindVersion{Name: name}
}

func (c *core) NowNs() int64 { return time.Now().UnixNano() }

// launcher plays the launcher. Its boxes start at once and end when they are told to.
type launcher struct {
	unit *launcherv1beta1.Unit

	mu     sync.Mutex
	up     bool
	turned chan struct{}
	// downs is how often it went away, so that a short absence is not missed.
	downs   int
	watcher sandbox.Watcher
	states  map[string]*launcherv1beta1.BoxState
	asked   []string
	// loses is how many of the next answers to OpenBox do not arrive, since the launcher ends then.
	loses int
	// holds keeps every box waiting for its start.
	holds bool
	// deaf has the commands take no notice of a signal.
	deaf bool
	// silent is the request that gets no answer: "" for none, "signal", "erase", or "all". silenced is how
	// many got none.
	silent   string
	silenced int
}

func (l *launcher) turn(up bool) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.up != up {
		l.up = up
		if !up {
			l.downs++
		}
		close(l.turned)
		l.turned = make(chan struct{})
	}
}

func (l *launcher) until(ctx context.Context, holds func() bool) error {
	for {
		l.mu.Lock()
		now, turned := holds(), l.turned
		l.mu.Unlock()
		if now {
			return nil
		}
		select {
		case <-turned:
		case <-ctx.Done():
			return ctx.Err()
		}
	}
}

func (l *launcher) Run(ctx context.Context, w sandbox.Watcher) error {
	l.mu.Lock()
	l.watcher = w
	l.mu.Unlock()
	for seen := 0; ; {
		if err := l.until(ctx, func() bool { seen = l.downs; return l.up }); err != nil {
			return err
		}
		if err := w.Up(ctx); err != nil {
			return err
		}
		if err := l.until(ctx, func() bool { return l.downs > seen }); err != nil {
			return err
		}
		w.Down()
	}
}

func (l *launcher) Wait(ctx context.Context) error {
	return l.until(ctx, func() bool { return l.up })
}

func (l *launcher) Ask(ctx context.Context, r *launcherv1beta1.SandboxToLauncher) (*launcherv1beta1.LauncherToSandbox, error) {
	l.mu.Lock()
	if l.silent == "all" || l.silent == "signal" && r.GetSignalBox() != nil || l.silent == "erase" && r.GetEraseBoxes() != nil {
		l.silenced++
		l.mu.Unlock()
		<-ctx.Done()
		return nil, sandbox.ErrAway
	}
	if !l.up {
		l.mu.Unlock()
		return nil, sandbox.ErrAway
	}
	answer, tell, lost := l.answer(r)
	l.mu.Unlock()
	if lost {
		l.turn(false)
		return nil, sandbox.ErrAway
	}
	for _, state := range tell {
		l.watcher.BoxChanged(proto.CloneOf(state))
	}
	return answer, nil
}

func key(n *launcherv1beta1.BoxName) string {
	return fmt.Sprintf("%s.%d", n.GetRepeatKey(), n.GetSending())
}

func (l *launcher) answer(r *launcherv1beta1.SandboxToLauncher) (answer *launcherv1beta1.LauncherToSandbox, tell []*launcherv1beta1.BoxState, lost bool) {
	stateOf := func(state *launcherv1beta1.BoxState) (*launcherv1beta1.LauncherToSandbox, []*launcherv1beta1.BoxState, bool) {
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxState{BoxState: proto.CloneOf(state)}}, []*launcherv1beta1.BoxState{state}, false
	}
	settle := func(name *launcherv1beta1.BoxName, cause launcherv1beta1.NotStartedCause, why string) *launcherv1beta1.BoxState {
		state := l.states[key(name)]
		if state == nil || state.GetWaiting() != nil {
			state = &launcherv1beta1.BoxState{Name: name, Why: why, State: &launcherv1beta1.BoxState_NotStarted{NotStarted: &launcherv1beta1.BoxNotStarted{Cause: cause}}}
			l.states[key(name)] = state
		}
		return state
	}
	switch m := r.GetRequest().(type) {
	case *launcherv1beta1.SandboxToLauncher_GetUnit:
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_Unit{Unit: l.unit}}, nil, false
	case *launcherv1beta1.SandboxToLauncher_OpenBox:
		name := m.OpenBox.GetName()
		l.asked = append(l.asked, "open "+key(name))
		if l.states[key(name)] != nil {
			return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxExists{BoxExists: &launcherv1beta1.BoxExists{Name: name}}}, nil, false
		}
		state := &launcherv1beta1.BoxState{Name: name, OutputPath: filepath.Join(l.unit.GetOutputs(), key(name)), State: &launcherv1beta1.BoxState_Running{Running: &launcherv1beta1.BoxRunning{}}}
		if l.holds {
			state.State = &launcherv1beta1.BoxState_Waiting{Waiting: &launcherv1beta1.BoxWaiting{}}
		}
		if err := os.WriteFile(state.GetOutputPath(), []byte("out"), 0o600); err != nil {
			panic(err)
		}
		state.OutputBytes = 3
		l.states[key(name)] = state
		if l.loses > 0 {
			l.loses--
			return nil, nil, true
		}
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxOpened{BoxOpened: &launcherv1beta1.BoxOpened{Name: name}}}, []*launcherv1beta1.BoxState{state}, false
	case *launcherv1beta1.SandboxToLauncher_LookAtBox:
		l.asked = append(l.asked, "look "+key(m.LookAtBox.GetName()))
		return stateOf(settle(m.LookAtBox.GetName(), launcherv1beta1.NotStartedCause_NOT_STARTED_CAUSE_ASKED, ""))
	case *launcherv1beta1.SandboxToLauncher_SignalBox:
		s := m.SignalBox
		l.asked = append(l.asked, fmt.Sprintf("signal %s %d %s", key(s.GetName()), s.GetSignal(), s.GetWhy()))
		state := l.states[key(s.GetName())]
		if s.GetWhy() != "" {
			state = settle(s.GetName(), launcherv1beta1.NotStartedCause_NOT_STARTED_CAUSE_CANCELLED, s.GetWhy())
		}
		if state.GetRunning() != nil && s.GetWhy() != "" && !l.deaf {
			state = l.ended(state, 15, s.GetWhy())
		}
		return stateOf(state)
	case *launcherv1beta1.SandboxToLauncher_ForgetBox:
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxForgotten{BoxForgotten: &launcherv1beta1.BoxForgotten{RepeatKey: m.ForgetBox.GetRepeatKey()}}}, nil, false
	case *launcherv1beta1.SandboxToLauncher_EraseBoxes:
		prefix := m.EraseBoxes.GetKeyPrefix()
		l.asked = append(l.asked, "erase "+prefix)
		maps.DeleteFunc(l.states, func(name string, _ *launcherv1beta1.BoxState) bool { return strings.HasPrefix(name, prefix) })
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxesErased{BoxesErased: &launcherv1beta1.BoxesErased{KeyPrefix: prefix}}}, nil, false
	case *launcherv1beta1.SandboxToLauncher_ListBoxes:
		listing := &launcherv1beta1.BoxListing{}
		for _, state := range l.states {
			listing.Boxes = append(listing.Boxes, proto.CloneOf(state))
		}
		return &launcherv1beta1.LauncherToSandbox{Message: &launcherv1beta1.LauncherToSandbox_BoxListing{BoxListing: listing}}, listing.GetBoxes(), false
	}
	panic("a request that is none")
}

// ended makes a box ended by a signal, or with status 0. The caller holds the lock.
func (l *launcher) ended(state *launcherv1beta1.BoxState, signal int32, why string) *launcherv1beta1.BoxState {
	state = proto.CloneOf(state)
	state.Why = why
	end := &corev1beta1.ProcessEnd{How: &corev1beta1.ProcessEnd_ExitStatus{}}
	if signal != 0 {
		end = &corev1beta1.ProcessEnd{How: &corev1beta1.ProcessEnd_Signal{Signal: signal}}
	}
	state.State = &launcherv1beta1.BoxState_Ended{Ended: end}
	l.states[key(state.GetName())] = state
	return state
}

// finish has a command end by itself, and tells it when the launcher is there.
func (l *launcher) finish(name string) {
	l.mu.Lock()
	state, up := l.ended(l.states[name], 0, ""), l.up
	l.mu.Unlock()
	if up {
		l.watcher.BoxChanged(state)
	}
}

func (l *launcher) silence(what string) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.silent = what
}

func (l *launcher) requests() []string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return append([]string(nil), l.asked...)
}

type bench struct {
	*testing.T
	core     *core
	launcher *launcher
	work     string
	ended    chan error
}

func newBench(t *testing.T, change ...func(*launcher)) *bench {
	t.Helper()
	top := t.TempDir()
	b := &bench{T: t, work: top + "/work", core: &core{events: make(chan *plugin.Event)}, ended: make(chan error, 1)}
	require.NoError(t, os.Mkdir(b.work, 0o755))
	require.NoError(t, os.Mkdir(top+"/outputs", 0o755))
	b.launcher = &launcher{up: true, turned: make(chan struct{}), states: map[string]*launcherv1beta1.BoxState{}, unit: &launcherv1beta1.Unit{
		Identity: &corev1beta1.Identity{Mark: []byte("0123456789abcdef")}, Folder: b.work, Outputs: top + "/outputs",
		Folders: []*launcherv1beta1.UnitFolder{{Target: b.work, Writable: true}},
	}}
	for _, c := range change {
		c(b.launcher)
	}
	ctx, stop := context.WithCancel(t.Context())
	service := sandbox.NewService("desk", b.core, b.launcher, slog.New(slog.DiscardHandler))
	over := make(chan struct{})
	go func() {
		b.ended <- service.Run(ctx)
		close(over)
	}()
	t.Cleanup(func() { stop(); <-over })
	return b
}

func (b *bench) registered(times int) {
	b.Helper()
	require.Eventually(b, func() bool {
		b.core.mu.Lock()
		defer b.core.mu.Unlock()
		return len(b.core.units) == times
	}, patience, time.Millisecond)
}

func (b *bench) act(device, kind, key string, arguments proto.Message) {
	b.Helper()
	content, err := proto.Marshal(arguments)
	require.NoError(b, err)
	b.core.events <- &plugin.Event{Action: &receive.Action{
		RepeatKey: key, Sending: 1, Device: "desk." + device, Type: kind, Arguments: content, ExpiresNs: time.Now().Add(time.Minute).UnixNano(),
	}}
}

func (b *bench) start(key string) {
	b.act("command", "start", key, &commandv1beta1.Start{Script: "true"})
}

func (b *bench) tell(m *pluginv1beta1.CoreToPlugin) {
	b.core.events <- &plugin.Event{Message: m}
}

func (b *bench) cancel(key string) {
	b.tell(&pluginv1beta1.CoreToPlugin{Message: &pluginv1beta1.CoreToPlugin_CancelSending{CancelSending: &pluginv1beta1.CancelSending{Unit: "desk", RepeatKey: key, Sending: 1}}})
}

func (b *bench) reports(key string) []*pluginv1beta1.ActionReport {
	b.core.mu.Lock()
	defer b.core.mu.Unlock()
	var out []*pluginv1beta1.ActionReport
	for _, m := range b.core.mail {
		if r := m.GetActionReport(); r.GetRepeatKey() == key {
			out = append(out, r)
		}
	}
	return out
}

// last returns how a sending came to its end, nil for one that did not start.
func (b *bench) last(key string) *corev1beta1.End {
	b.Helper()
	var end *corev1beta1.End
	require.Eventually(b, func() bool {
		for _, r := range b.reports(key) {
			if r.GetEnded() != nil || r.GetNotStarted() != nil {
				end = r.GetEnded()
				return true
			}
		}
		return false
	}, patience, time.Millisecond, "the end of %s", key)
	return end
}

// halted waits for the answer to a halt or a release and returns the commands that it names.
func (b *bench) halted(epoch uint64) []string {
	b.Helper()
	var named []string
	require.Eventually(b, func() bool {
		b.core.mu.Lock()
		defer b.core.mu.Unlock()
		if len(b.core.halts) == 0 || b.core.halts[len(b.core.halts)-1].GetEpoch() != epoch {
			return false
		}
		for _, stop := range b.core.halts[len(b.core.halts)-1].GetUnconfirmed() {
			named = append(named, stop.GetRepeatKey())
		}
		return true
	}, patience, time.Millisecond, "a HaltDone")
	return named
}

// why is the reason that a halt gave for an action.
func (b *bench) why(epoch uint64, key string) string {
	b.core.mu.Lock()
	defer b.core.mu.Unlock()
	for _, done := range b.core.halts {
		for _, stop := range done.GetUnconfirmed() {
			if done.GetEpoch() == epoch && stop.GetRepeatKey() == key {
				return stop.GetReason()
			}
		}
	}
	return ""
}

// forgot reports whether the core was told that keys are forgotten.
func (b *bench) forgot() bool {
	b.core.mu.Lock()
	defer b.core.mu.Unlock()
	return slices.ContainsFunc(b.core.mail, func(m *pluginv1beta1.PluginToCore) bool { return m.GetActionsForgotten() != nil })
}

func (b *bench) erase(prefix string) {
	b.tell(&pluginv1beta1.CoreToPlugin{Message: &pluginv1beta1.CoreToPlugin_EraseActions{EraseActions: &pluginv1beta1.EraseActions{Unit: "desk", KeyPrefix: prefix}}})
}

func (b *bench) erased() bool {
	b.core.mu.Lock()
	defer b.core.mu.Unlock()
	return slices.ContainsFunc(b.core.mail, func(m *pluginv1beta1.PluginToCore) bool { return m.GetActionsErased() != nil })
}

func (b *bench) running(key string) {
	b.Helper()
	require.Eventually(b, func() bool {
		r := b.reports(key)
		return len(r) > 0 && r[0].GetRunning() != nil
	}, patience, time.Millisecond, "that %s runs", key)
}

func TestService_RegistersNothingWithoutItsFolder(t *testing.T) {
	for name, spoil := range map[string]func(*launcherv1beta1.Unit){
		"no folders":            func(u *launcherv1beta1.Unit) { u.Folders = nil },
		"only other ones":       func(u *launcherv1beta1.Unit) { u.Folders[0].Target += "/in" },
		"a folder that is \"\"": func(u *launcherv1beta1.Unit) { u.Folder, u.Folders[0].Target = "", "" },
		"no mark":               func(u *launcherv1beta1.Unit) { u.Identity.Mark = nil },
	} {
		t.Run(name, func(t *testing.T) {
			b := newBench(t, func(l *launcher) { spoil(l.unit) })
			select {
			case err := <-b.ended:
				require.ErrorContains(t, err, "broke the contract")
			case <-time.After(patience):
				t.Fatal("it goes on")
			}
			assert.Empty(t, b.core.units)
			b.ended <- nil
		})
	}
}

func TestService_OpensInTheOrderThatActionsCame(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	var want []string
	for n := range 50 {
		b.start(fmt.Sprintf("k%d", n))
		want = append(want, fmt.Sprintf("open k%d.1", n))
	}
	b.running("k49")
	assert.Equal(t, want, b.launcher.requests())
}

func TestService_OneCommandWhenTheAnswerIsLost(t *testing.T) {
	b := newBench(t, func(l *launcher) { l.loses = 1 })
	b.registered(1)
	b.start("a")
	require.Eventually(t, func() bool { return b.launcher.until(t.Context(), func() bool { return b.launcher.downs == 1 }) == nil }, patience, time.Millisecond)
	b.launcher.finish("a.1")
	b.launcher.turn(true)
	assert.Equal(t, corev1beta1.Outcome_OUTCOME_DONE, b.last("a").GetOutcome())
	reports := b.reports("a")
	require.Len(t, reports, 3)
	assert.NotNil(t, reports[0].GetRunning())
	assert.Equal(t, uint64(3), reports[1].GetOutput().GetNextOffset())
	b.core.mu.Lock()
	defer b.core.mu.Unlock()
	var reach []bool
	for _, m := range b.core.mail {
		if m.GetUnitReach() != nil {
			reach = append(reach, m.GetUnitReach().GetReachable())
		}
	}
	assert.Equal(t, []bool{false, true}, reach)
}

func TestService_ASendingThatComesTwiceRunsOnce(t *testing.T) {
	// A box that waits, so that the second comes before the end of the first.
	b := newBench(t, func(l *launcher) { l.holds = true })
	b.registered(1)
	b.start("a")
	b.start("a")
	b.start("after")
	require.Eventually(t, func() bool { return slices.Contains(b.launcher.requests(), "open after.1") }, patience, time.Millisecond)
	assert.Equal(t, []string{"open a.1", "open after.1"}, b.launcher.requests())
}

func TestService_FollowsABoxThatIsThereAlready(t *testing.T) {
	b := newBench(t, func(l *launcher) {
		l.states["a.1"] = &launcherv1beta1.BoxState{Name: &launcherv1beta1.BoxName{RepeatKey: "a", Sending: 1}, State: &launcherv1beta1.BoxState_Running{Running: &launcherv1beta1.BoxRunning{}}}
	})
	b.registered(1)
	b.start("a")
	b.running("a")
	b.launcher.finish("a.1")
	assert.Equal(t, corev1beta1.Outcome_OUTCOME_DONE, b.last("a").GetOutcome())
}

func TestService_AStopBeforeTheLauncherIsAskedKeepsTheCommandFromStarting(t *testing.T) {
	for name, tt := range map[string]struct {
		stop func(*bench)
		want *corev1beta1.End
	}{
		"cancel": {func(b *bench) { b.cancel("a") }, &corev1beta1.End{Outcome: corev1beta1.Outcome_OUTCOME_CANCELLED, Reason: corev1beta1.EndReason_END_REASON_CANCEL}},
		"halt": {func(b *bench) { b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 7}}; b.halted(7) },
			&corev1beta1.End{Outcome: corev1beta1.Outcome_OUTCOME_CANCELLED, Reason: corev1beta1.EndReason_END_REASON_HALT}},
		"release": {func(b *bench) {
			b.core.events <- &plugin.Event{Release: &pluginv1beta1.Release{Epoch: 7}}
			b.halted(7)
		}, nil},
	} {
		t.Run(name, func(t *testing.T) {
			b := newBench(t)
			b.registered(1)
			b.launcher.turn(false)
			b.start("a")
			tt.stop(b)
			b.launcher.turn(true)
			end := b.last("a")
			assert.Equal(t, tt.want.GetOutcome(), end.GetOutcome())
			assert.Equal(t, tt.want.GetReason(), end.GetReason())
			assert.NotContains(t, b.launcher.requests(), "open a.1")
			assert.Len(t, b.reports("a"), 1)
		})
	}
}

func TestService_AStopWhileTheBoxWaits(t *testing.T) {
	b := newBench(t, func(l *launcher) { l.holds = true })
	b.registered(1)
	b.start("a")
	b.start("b")
	require.Eventually(t, func() bool { return len(b.launcher.requests()) == 2 }, patience, time.Millisecond)
	b.cancel("a")
	assert.Equal(t, corev1beta1.EndReason_END_REASON_CANCEL, b.last("a").GetReason())
	b.core.events <- &plugin.Event{Release: &pluginv1beta1.Release{Epoch: 3}}
	assert.Nil(t, b.last("b"), "it is not started, and may be sent again")
	b.halted(3)
}

func TestService_AHaltReachesWhatThisProcessDoesNotKnow(t *testing.T) {
	b := newBench(t, func(l *launcher) {
		l.states["old.1"] = &launcherv1beta1.BoxState{Name: &launcherv1beta1.BoxName{RepeatKey: "old", Sending: 1}, State: &launcherv1beta1.BoxState_Running{Running: &launcherv1beta1.BoxRunning{}}}
		l.states["over.1"] = l.ended(&launcherv1beta1.BoxState{Name: &launcherv1beta1.BoxName{RepeatKey: "over", Sending: 1}}, 0, "")
	})
	b.registered(1)
	b.start("a")
	b.running("a")
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 9}}
	b.halted(9)
	requests := b.launcher.requests()
	assert.Contains(t, requests, "signal old.1 15 halt")
	assert.Contains(t, requests, "signal a.1 15 halt")
	assert.NotContains(t, strings.Join(requests, "\n"), "over.1")
	assert.Equal(t, corev1beta1.EndReason_END_REASON_HALT, b.last("a").GetReason())
}

func TestService_AHaltNamesWhatHasNotEnded(t *testing.T) {
	b := newBench(t, func(l *launcher) { l.deaf = true })
	b.registered(1)
	b.start("b")
	b.start("a")
	b.running("a")
	b.running("b")
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 5}}
	assert.Equal(t, []string{"a", "b"}, b.halted(5))
	assert.Equal(t, "it was told to stop and has not ended", b.why(5, "a"))

	b.launcher.finish("a.1")
	b.last("a")
	b.launcher.turn(false)
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 6}}
	assert.Equal(t, []string{"b"}, b.halted(6), "also while the launcher is away")

	b.core.events <- &plugin.Event{Release: &pluginv1beta1.Release{Epoch: 7}}
	assert.Empty(t, b.halted(7), "a release lets a command run")
}

func TestService_AHaltIsAnsweredWhileTheLauncherIsSilent(t *testing.T) {
	for _, what := range []string{"signal", "all"} {
		t.Run(what, func(t *testing.T) {
			b := newBench(t)
			b.registered(1)
			b.start("a")
			b.running("a")
			b.launcher.silence(what)
			began := time.Now()
			b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 5}}
			assert.Equal(t, []string{"a"}, b.halted(5))
			assert.Less(t, time.Since(began), 3*time.Second, "the core ends a plugin that takes longer")
			assert.Equal(t, "the launcher has not said that it was told to stop", b.why(5, "a"))

			b.launcher.silence("")
			b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 6}}
			assert.Empty(t, b.halted(6), "the signal reaches it now")
		})
	}
}

func TestService_AReleaseIsAnsweredWhileTheLauncherIsSilent(t *testing.T) {
	b := newBench(t, func(l *launcher) { l.holds = true })
	b.registered(1)
	b.start("a")
	require.Eventually(t, func() bool { return slices.Contains(b.launcher.requests(), "open a.1") }, patience, time.Millisecond)
	b.launcher.silence("all")
	began := time.Now()
	b.core.events <- &plugin.Event{Release: &pluginv1beta1.Release{Epoch: 5}}
	b.halted(5)
	assert.Less(t, time.Since(began), 3*time.Second)
}

func TestService_ACancelOfWhatIsNotKnownDoesNothing(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	b.cancel("nobody")
	b.start("a")
	b.running("a")
	assert.Equal(t, []string{"open a.1"}, b.launcher.requests())
	assert.Empty(t, b.reports("nobody"))
}

func TestService_AnotherUnitEndsIt(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	b.launcher.turn(false)
	b.launcher.mu.Lock()
	b.launcher.unit = proto.CloneOf(b.launcher.unit)
	b.launcher.unit.Identity.Mark[0]++
	b.launcher.mu.Unlock()
	b.launcher.turn(true)
	select {
	case err := <-b.ended:
		require.ErrorContains(t, err, "another unit")
	case <-time.After(patience):
		t.Fatal("it goes on as the unit it was")
	}
	b.ended <- nil
}

func TestService_RegistersAgainWhenItWasTakenOut(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	b.start("a")
	b.running("a")
	b.launcher.turn(false)
	b.tell(&pluginv1beta1.CoreToPlugin{Message: &pluginv1beta1.CoreToPlugin_UnitTakenOut{UnitTakenOut: &pluginv1beta1.UnitTakenOut{Unit: "desk"}}})
	// The next event is taken when that one has been worked on.
	b.cancel("nobody")
	b.launcher.finish("a.1")
	b.launcher.turn(true)
	b.registered(2)
	b.tell(&pluginv1beta1.CoreToPlugin{Message: &pluginv1beta1.CoreToPlugin_AskOpen{AskOpen: &pluginv1beta1.AskOpen{Unit: "desk", Sendings: []*pluginv1beta1.OpenSending{
		{RepeatKey: "a", Sending: 1, Device: "desk.command", Type: "start"},
	}}}})
	require.Eventually(t, func() bool {
		b.core.mu.Lock()
		defer b.core.mu.Unlock()
		for _, m := range b.core.mail {
			if m.GetOpenAnswer().GetEnded() != nil {
				return true
			}
		}
		return false
	}, patience, time.Millisecond)
	for _, r := range b.reports("a") {
		assert.Nil(t, r.GetEnded(), "the end is the answer, and not told beside it")
	}
}

func TestService_RefusesAnEnvironmentThatCannotBe(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	many := map[string]string{}
	for n := range 5 {
		many[fmt.Sprintf("N%d", n)] = strings.Repeat("x", 110_000)
	}
	for name, start := range map[string]*commandv1beta1.Start{
		"a": {Script: "true", Environment: map[string]string{"A=B": "x"}}, "b": {Script: "true", Environment: map[string]string{"": "x"}},
		"c": {Script: "true", Environment: map[string]string{"A": "x\x00B=y"}}, "d": {Script: "true", Environment: map[string]string{"A": strings.Repeat("x", 131_070)}},
		"e": {Script: "true", Environment: many}, "f": {Script: "true\x00"},
	} {
		b.act("command", "start", name, start)
		assert.Equal(t, corev1beta1.EndReason_END_REASON_INVALID, b.last(name).GetReason(), name)
	}
	assert.Empty(t, b.launcher.requests())
}

func write(path, content string) *filesv1beta1.Write {
	digest := sha256.Sum256([]byte(content))
	return &filesv1beta1.Write{Path: path, From: &filesv1beta1.Write_Absent{Absent: true}, To: digest[:], Content: []byte(content)}
}

func TestService_ALongActionOnFilesHoldsUpNeitherAHaltNorACommand(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	// Its digest takes some seconds, and no room on the disk.
	big, err := os.Create(b.work + "/big")
	require.NoError(t, err)
	require.NoError(t, errors.Join(big.Truncate(6<<30), big.Close()))
	b.act("files", "read", "read", &filesv1beta1.Read{Path: "big", MaxBytes: 1})
	b.act("files", "write", "slow", write("big", "x"))
	b.act("files", "write", "cancelled", write("cancelled", "x"))
	b.act("files", "write", "halted", write("halted", "x"))
	b.start("a")
	b.running("a")
	b.cancel("cancelled")
	began := time.Now()
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 5}}
	assert.Equal(t, []string{"read", "slow"}, b.halted(5), "they have begun and have not ended")
	assert.Less(t, time.Since(began), time.Second)
	assert.Empty(t, b.reports("read"), "the control: it still reads")
	assert.Equal(t, corev1beta1.EndReason_END_REASON_CANCEL, b.last("cancelled").GetReason())
	assert.Equal(t, corev1beta1.EndReason_END_REASON_HALT, b.last("halted").GetReason())
	assert.Equal(t, corev1beta1.Outcome_OUTCOME_DONE, b.last("read").GetOutcome(), "what has begun ends")
	assert.Equal(t, corev1beta1.EndReason_END_REASON_KIND, b.last("slow").GetReason())
	assert.NoFileExists(t, b.work+"/cancelled")
	assert.NoFileExists(t, b.work+"/halted")

	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 6}}
	assert.Empty(t, b.halted(6), "all of it has ended")
}

func TestService_AHaltNamesNoActionThatTheCoreLetGo(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	big, err := os.Create(b.work + "/big")
	require.NoError(t, err)
	require.NoError(t, errors.Join(big.Truncate(6<<30), big.Close()))
	b.act("files", "read", "read", &filesv1beta1.Read{Path: "big", MaxBytes: 1})
	b.start("a")
	b.running("a")
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 5}}
	require.Equal(t, []string{"read"}, b.halted(5))
	b.tell(&pluginv1beta1.CoreToPlugin{Message: &pluginv1beta1.CoreToPlugin_ForgetActions{ForgetActions: &pluginv1beta1.ForgetActions{Unit: "desk", RepeatKeys: []string{"read"}}}})
	require.Eventually(t, b.forgot, patience, time.Millisecond)
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 6}}
	assert.Empty(t, b.halted(6))
	assert.Empty(t, b.reports("read"), "the control: it still reads")
}

func TestService_ErasesAForgottenConversationAndNoOther(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	for _, key := range []string{"old-1", "new-1"} {
		b.start(key)
		b.running(key)
	}
	b.erase("old-")
	require.Eventually(t, b.erased, patience, time.Millisecond)
	assert.Contains(t, b.launcher.requests(), "erase old-")
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 5}}
	assert.Empty(t, b.halted(5))
	assert.NotContains(t, b.launcher.requests(), "signal old-1.1 15 halt", "it is not known here any more")
	assert.Equal(t, corev1beta1.EndReason_END_REASON_HALT, b.last("new-1").GetReason(), "the other conversation went on until then")
	for _, report := range b.reports("old-1") {
		assert.Nil(t, report.GetEnded(), "nobody waits for its end")
	}
}

func TestService_AHaltNamesAForgottenConversationUntilItIsErased(t *testing.T) {
	b := newBench(t, func(l *launcher) { l.deaf = true })
	b.registered(1)
	b.start("old-1")
	b.running("old-1")
	b.launcher.silence("erase")
	b.erase("old-")
	require.Eventually(t, func() bool {
		b.launcher.mu.Lock()
		defer b.launcher.mu.Unlock()
		return b.launcher.silenced == 1
	}, patience, time.Millisecond)
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 5}}
	assert.Equal(t, []string{"old-1"}, b.halted(5))
	assert.False(t, b.erased())

	// The core says it again when the unit is back.
	b.launcher.silence("")
	b.erase("old-")
	require.Eventually(t, b.erased, patience, time.Millisecond)
	b.core.events <- &plugin.Event{Halt: &pluginv1beta1.Halt{Epoch: 6}}
	assert.Empty(t, b.halted(6))
}

// opened tells whether this process has the file open.
func opened(path string) bool {
	file, err := os.Stat(path)
	if err != nil {
		return false
	}
	entries, _ := os.ReadDir("/dev/fd")
	return slices.ContainsFunc(entries, func(entry os.DirEntry) bool {
		held, err := os.Stat("/dev/fd/" + entry.Name())
		return err == nil && os.SameFile(held, file)
	})
}

func TestService_AForgottenConversationIsErasedOnceItsFilesAreDone(t *testing.T) {
	b := newBench(t)
	b.registered(1)
	for _, name := range []string{"/read", "/written"} {
		big, err := os.Create(b.work + name)
		require.NoError(t, err)
		require.NoError(t, errors.Join(big.Truncate(2<<30), big.Close()))
	}
	b.act("files", "read", "old-read", &filesv1beta1.Read{Path: "read", MaxBytes: 1})
	require.Eventually(t, func() bool { return opened(b.work + "/read") }, patience, time.Millisecond, "that the read begins")
	b.act("files", "write", "new-slow", write("written", "x"))
	b.act("files", "write", "old-waits", write("made", "x"))
	b.erase("old-")
	// What waits for its turn does not begin, and what has begun ends first.
	require.Eventually(t, b.erased, patience, time.Millisecond)
	// Only the read opens that file.
	assert.False(t, opened(b.work+"/read"), "it was erased while the read went on")
	assert.Equal(t, corev1beta1.Outcome_OUTCOME_DONE, b.last("old-read").GetOutcome())
	assert.NoFileExists(t, b.work+"/made")
}
