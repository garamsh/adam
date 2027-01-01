package tools_test

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"sync/atomic"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/tools"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

// What the suite of adam-conformance does not look at: the reach of the server, a unit that was taken
// out, a sending that comes twice and what is asked of an open one.

type fakeCore struct {
	events chan *plugin.Event
	// What the connection told the core, in order.
	told chan any
	// stuck, when set, holds back every sending until it is closed, as a core that does not read.
	stuck chan struct{}
	// refuse is how many registrations fail.
	refuse atomic.Int32
}

func (f *fakeCore) Next(ctx context.Context) (*plugin.Event, error) {
	select {
	case event := <-f.events:
		return event, nil
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

func (f *fakeCore) say1(told any) error {
	if f.stuck != nil {
		<-f.stuck
	}
	f.told <- told
	return nil
}

func (f *fakeCore) Send(m *pluginv1alpha1.PluginToCore) error   { return f.say1(m.GetMessage()) }
func (f *fakeCore) Report(r *pluginv1alpha1.ActionReport) error { return f.say1(r) }
func (f *fakeCore) Register(u *pluginv1alpha1.RegisterUnit) error {
	if f.refuse.Add(-1) >= 0 {
		return errors.New("not sent")
	}
	return f.say1(u)
}
func (f *fakeCore) HaltDone(epoch uint64, unconfirmed ...*corev1alpha1.UnconfirmedStop) error {
	f.told <- &pluginv1alpha1.HaltDone{Epoch: epoch, Unconfirmed: unconfirmed}
	return nil
}
func (f *fakeCore) Kind(name string) *corev1alpha1.KindVersion {
	return &corev1alpha1.KindVersion{Name: name}
}
func (f *fakeCore) NowNs() int64 { return 1 }

func (f *fakeCore) say(message *pluginv1alpha1.CoreToPlugin) {
	f.events <- &plugin.Event{Message: message}
}

// next returns what the connection told the core next, which has to be a T.
func next[T any](t *testing.T, core *fakeCore) T {
	t.Helper()
	select {
	case told := <-core.told:
		message, ok := told.(T)
		require.True(t, ok, "it told %T %v", told, told)
		return message
	case <-time.After(5 * time.Second):
		require.FailNow(t, "it told nothing")
	}
	var none T
	return none
}

// heldService reports what the test hands it, and its calls end when they are broken off.
type heldService struct {
	updates chan tools.Update
	calls   chan string
	// ended is how many calls were broken off.
	ended atomic.Int32
}

func (s *heldService) Watch(ctx context.Context, report func(tools.Update)) {
	for {
		select {
		case update := <-s.updates:
			report(update)
		case <-ctx.Done():
			return
		}
	}
}

func (s *heldService) Call(ctx context.Context, call *toolsv1alpha1.Call) *corev1alpha1.End {
	s.calls <- call.GetTool()
	<-ctx.Done()
	s.ended.Add(1)
	return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_UNCERTAIN, Message: context.Cause(ctx).Error()}
}

func serve(t *testing.T) (*fakeCore, *heldService) {
	t.Helper()
	core := &fakeCore{events: make(chan *plugin.Event), told: make(chan any, 16)}
	return core, serveTo(t, core)
}

func serveTo(t *testing.T, core *fakeCore) *heldService {
	t.Helper()
	service := &heldService{updates: make(chan tools.Update), calls: make(chan string, 16)}
	ctx, cancel := context.WithCancel(t.Context())
	served := make(chan error)
	go func() {
		served <- tools.Serve(ctx, core, tools.Unit{Name: "notes"}, service, slog.New(slog.NewTextHandler(io.Discard, nil)))
	}()
	t.Cleanup(func() {
		cancel()
		assert.ErrorIs(t, <-served, context.Canceled)
	})
	return service
}

var atServer = tools.Update{Reachable: true, Server: "fake 1", List: &toolsv1alpha1.ToolList{Tools: []*toolsv1alpha1.Tool{{Name: "echo"}}}}

func registered(number uint64) *pluginv1alpha1.CoreToPlugin {
	return &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_UnitRegistered{
		UnitRegistered: &pluginv1alpha1.UnitRegistered{Unit: "notes", DeviceNumbers: []uint64{number}},
	}}
}

// list returns the names in the list that the connection sends next, and the device it is of.
func list(t *testing.T, core *fakeCore) (uint64, []string) {
	t.Helper()
	event := next[*pluginv1alpha1.PluginToCore_StreamPiece](t, core).StreamPiece.GetEvent()
	sent := &toolsv1alpha1.ToolList{}
	require.NoError(t, proto.Unmarshal(event.GetData(), sent))
	var names []string
	for _, tool := range sent.GetTools() {
		names = append(names, tool.GetName())
	}
	return event.GetDeviceNumber(), names
}

func TestTheUnitFollowsTheReachOfItsServer(t *testing.T) {
	core, service := serve(t)
	// A server that was never reached is not registered.
	service.updates <- tools.Update{}
	service.updates <- atServer

	unit := next[*pluginv1alpha1.RegisterUnit](t, core)
	require.Len(t, unit.GetDevices(), 1)
	assert.Equal(t, "notes.tools", unit.GetDevices()[0].GetName())
	assert.Equal(t, pluginv1alpha1.Reach_REACH_ELSEWHERE, unit.GetReach())
	values := &toolsv1alpha1.Values{}
	require.NoError(t, proto.Unmarshal(unit.GetDevices()[0].GetValues(), values))
	assert.Equal(t, "fake 1", values.GetServer())
	assert.Equal(t, uint64(120_000), values.GetCallTimeoutMs())

	core.say(registered(7))
	number, names := list(t, core)
	assert.Equal(t, uint64(7), number)
	assert.Equal(t, []string{"echo"}, names)

	service.updates <- tools.Update{}
	assert.False(t, next[*pluginv1alpha1.PluginToCore_UnitReach](t, core).UnitReach.GetReachable())
	service.updates <- atServer
	assert.True(t, next[*pluginv1alpha1.PluginToCore_UnitReach](t, core).UnitReach.GetReachable())
	list(t, core)

	core.say(&pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_UnitTakenOut{
		UnitTakenOut: &pluginv1alpha1.UnitTakenOut{Unit: "notes"},
	}})
	next[*pluginv1alpha1.RegisterUnit](t, core)
	core.say(registered(8))
	number, _ = list(t, core)
	assert.Equal(t, uint64(8), number)
}

func TestARegistrationThatWasNotSentIsMadeAgain(t *testing.T) {
	core, service := serve(t)
	core.refuse.Store(1)

	service.updates <- atServer
	require.Eventually(t, func() bool { return core.refuse.Load() <= 0 }, 5*time.Second, time.Millisecond)
	// Updates until one comes after the failure was noted.
	var told any
	require.Eventually(t, func() bool {
		service.updates <- atServer
		select {
		case told = <-core.told:
			return true
		default:
			return false
		}
	}, 5*time.Second, 10*time.Millisecond)

	assert.IsType(t, &pluginv1alpha1.RegisterUnit{}, told)
}

func TestAHaltIsAnsweredWhileTheCoreTakesNothing(t *testing.T) {
	core := &fakeCore{events: make(chan *plugin.Event), told: make(chan any, 64), stuck: make(chan struct{})}
	service := serveTo(t, core)
	// Before the connection is ended, which waits for what it sends.
	t.Cleanup(func() { close(core.stuck) })
	service.updates <- atServer
	service.updates <- tools.Update{}
	service.updates <- atServer
	core.say(registered(7))
	core.say(&pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_AskOpen{
		AskOpen: &pluginv1alpha1.AskOpen{Unit: "notes", Sendings: []*pluginv1alpha1.OpenSending{{RepeatKey: "a", Sending: 1}}},
	}})

	select {
	case core.events <- &plugin.Event{Halt: &pluginv1alpha1.Halt{Epoch: 3}}:
	case <-time.After(5 * time.Second):
		require.FailNow(t, "the halt was not read")
	}
	assert.Equal(t, uint64(3), next[*pluginv1alpha1.HaltDone](t, core).GetEpoch())
}

func TestASendingIsCarriedOutOnce(t *testing.T) {
	core, service := serve(t)
	arguments, err := proto.Marshal(&toolsv1alpha1.Call{Tool: "echo", Arguments: "{}"})
	require.NoError(t, err)
	act := &plugin.Event{Action: &receive.Action{RepeatKey: "a", Sending: 1, Arguments: arguments}}
	ask := func() *pluginv1alpha1.OpenAnswer {
		core.say(&pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_AskOpen{
			AskOpen: &pluginv1alpha1.AskOpen{Unit: "notes", Sendings: []*pluginv1alpha1.OpenSending{{RepeatKey: "a", Sending: 1}}},
		}})
		return next[*pluginv1alpha1.PluginToCore_OpenAnswer](t, core).OpenAnswer
	}
	assert.NotNil(t, ask().GetUnknown(), "before it came")

	core.events <- act
	core.events <- act
	assert.NotNil(t, ask().GetRunning(), "while it runs")
	core.say(&pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_CancelSending{
		CancelSending: &pluginv1alpha1.CancelSending{Unit: "notes", RepeatKey: "a", Sending: 1, Halt: true},
	}})
	end := next[*pluginv1alpha1.ActionReport](t, core).GetEnded()
	assert.Equal(t, tools.ErrHalted.Error(), end.GetMessage())
	assert.Equal(t, core.NowNs(), end.GetEndedNs())

	// It is over, and still not carried out again.
	core.events <- act
	assert.Equal(t, tools.ErrHalted.Error(), ask().GetEnded().GetMessage(), "after its end")
	assert.Len(t, service.calls, 1)

	core.say(&pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_ForgetActions{
		ForgetActions: &pluginv1alpha1.ForgetActions{Unit: "notes", RepeatKeys: []string{"a"}},
	}})
	forgotten := next[*pluginv1alpha1.PluginToCore_ActionsForgotten](t, core).ActionsForgotten
	assert.Equal(t, []string{"a"}, forgotten.GetRepeatKeys())
	assert.NotNil(t, ask().GetUnknown(), "after it was forgotten")
}

func TestAHaltBreaksOffACallThatTheCoreLetGoAndDoesNotNameIt(t *testing.T) {
	core, service := serve(t)
	arguments, err := proto.Marshal(&toolsv1alpha1.Call{Tool: "echo", Arguments: "{}"})
	require.NoError(t, err)
	core.events <- &plugin.Event{Action: &receive.Action{RepeatKey: "a", Sending: 1, Arguments: arguments}}
	core.events <- &plugin.Event{Action: &receive.Action{RepeatKey: "b", Sending: 1, Arguments: arguments}}
	<-service.calls
	<-service.calls
	core.say(&pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_ForgetActions{
		ForgetActions: &pluginv1alpha1.ForgetActions{Unit: "notes", RepeatKeys: []string{"a"}},
	}})
	next[*pluginv1alpha1.PluginToCore_ActionsForgotten](t, core)

	core.events <- &plugin.Event{Halt: &pluginv1alpha1.Halt{Epoch: 3}}
	var named []string
	for range 2 {
		switch told := (<-core.told).(type) {
		case *pluginv1alpha1.HaltDone:
			for _, stop := range told.GetUnconfirmed() {
				named = append(named, stop.GetRepeatKey())
			}
		case *pluginv1alpha1.ActionReport:
			assert.Equal(t, "b", told.GetRepeatKey())
		}
	}
	assert.Equal(t, []string{"b"}, named)
	require.Eventually(t, func() bool { return service.ended.Load() == 2 }, 5*time.Second, time.Millisecond, "both were broken off")
	core.events <- &plugin.Event{Halt: &pluginv1alpha1.Halt{Epoch: 4}}
	assert.Empty(t, next[*pluginv1alpha1.HaltDone](t, core).GetUnconfirmed())
}

func TestAReleaseIsAnsweredAndLetsACallRun(t *testing.T) {
	core, service := serve(t)
	arguments, err := proto.Marshal(&toolsv1alpha1.Call{Tool: "echo", Arguments: "{}"})
	require.NoError(t, err)
	core.events <- &plugin.Event{Action: &receive.Action{RepeatKey: "a", Sending: 1, Arguments: arguments}}
	<-service.calls

	core.events <- &plugin.Event{Release: &pluginv1alpha1.Release{Epoch: 3}}
	assert.Equal(t, uint64(3), next[*pluginv1alpha1.HaltDone](t, core).GetEpoch())
	// A halt ends it, so it ran until then.
	core.events <- &plugin.Event{Halt: &pluginv1alpha1.Halt{Epoch: 4}}
	var halted, done bool
	for range 2 {
		switch told := (<-core.told).(type) {
		case *pluginv1alpha1.HaltDone:
			done = told.GetEpoch() == 4
			require.Len(t, told.GetUnconfirmed(), 1)
			assert.Equal(t, "a", told.GetUnconfirmed()[0].GetRepeatKey())
		case *pluginv1alpha1.ActionReport:
			halted = told.GetEnded().GetMessage() == tools.ErrHalted.Error()
		}
	}
	assert.True(t, halted, "the call was ended by the halt")
	assert.True(t, done, "the halt was answered")
}

func TestAForgottenConversationIsErasedOnceItsCallsHaveEnded(t *testing.T) {
	core, service := serve(t)
	arguments, err := proto.Marshal(&toolsv1alpha1.Call{Tool: "echo", Arguments: "{}"})
	require.NoError(t, err)
	for _, key := range []string{"old-1", "new-1"} {
		core.events <- &plugin.Event{Action: &receive.Action{RepeatKey: key, Sending: 1, Arguments: arguments}}
		<-service.calls
	}
	core.say(&pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_EraseActions{
		EraseActions: &pluginv1alpha1.EraseActions{Unit: "notes", KeyPrefix: "old-"},
	}})
	// Its end comes first: nothing of it runs any more when the answer says so.
	assert.Equal(t, "old-1", next[*pluginv1alpha1.ActionReport](t, core).GetRepeatKey())
	erased := next[*pluginv1alpha1.PluginToCore_ActionsErased](t, core).ActionsErased
	assert.Equal(t, "notes", erased.GetUnit())
	assert.Equal(t, "old-", erased.GetKeyPrefix())
	assert.Equal(t, int32(1), service.ended.Load(), "the call of the other conversation goes on")

	core.say(&pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_AskOpen{
		AskOpen: &pluginv1alpha1.AskOpen{Unit: "notes", Sendings: []*pluginv1alpha1.OpenSending{{RepeatKey: "old-1", Sending: 1}, {RepeatKey: "new-1", Sending: 1}}},
	}})
	assert.NotNil(t, next[*pluginv1alpha1.PluginToCore_OpenAnswer](t, core).OpenAnswer.GetUnknown(), "nothing is known of it")
	assert.NotNil(t, next[*pluginv1alpha1.PluginToCore_OpenAnswer](t, core).OpenAnswer.GetRunning())
}
