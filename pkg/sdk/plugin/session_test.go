//go:build unix

package plugin_test

import (
	"context"
	"fmt"
	"io"
	"math"
	"net"
	"os"
	"runtime"
	"slices"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"testing/synctest"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	commandv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	pointerv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/pointer/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

func pair(t *testing.T) (net.Conn, net.Conn) {
	t.Helper()
	numbers, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
	require.NoError(t, err)
	var conns [2]net.Conn
	for i, number := range numbers {
		file := os.NewFile(uintptr(number), "socket")
		conns[i], err = net.FileConn(file)
		require.NoError(t, err)
		require.NoError(t, file.Close())
		t.Cleanup(func() { _ = conns[i].Close() })
	}
	return conns[0], conns[1]
}

type core struct{ main, halt net.Conn }

func (c core) say(t *testing.T, message *pluginv1alpha1.CoreToPlugin) {
	t.Helper()
	require.NoError(t, frame.Write(c.main, message))
}

func (c core) hear(t *testing.T) *pluginv1alpha1.PluginToCore {
	t.Helper()
	message := &pluginv1alpha1.PluginToCore{}
	require.NoError(t, frame.Read(c.main, message))
	return message
}

func (c core) stop(t *testing.T, epoch uint64) {
	t.Helper()
	require.NoError(t, frame.Write(c.halt, &pluginv1alpha1.HaltToPlugin{
		Message: &pluginv1alpha1.HaltToPlugin_Halt{Halt: &pluginv1alpha1.Halt{Epoch: epoch}},
	}))
}

func open(t *testing.T, lostAfterMs uint32) (core, *plugin.Session) {
	t.Helper()
	mainPlugin, mainCore := pair(t)
	haltPlugin, haltCore := pair(t)
	c := core{main: mainCore, halt: haltCore}
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_Welcome{Welcome: &pluginv1alpha1.Welcome{
		RunId: "run", NowNs: 1000, PingEveryMs: 2000, LostAfterMs: lostAfterMs,
	}}})
	kinds, err := kind.Common()
	require.NoError(t, err)
	data, err := os.ReadFile("../receive/testdata/arm.binpb")
	require.NoError(t, err)
	arm, err := kind.Parse(data)
	require.NoError(t, err)
	kinds[arm.Version.GetName()] = arm
	session, err := plugin.Open(mainPlugin, haltPlugin, &pluginv1alpha1.Hello{Role: pluginv1alpha1.Role_ROLE_CONNECTION}, kinds)
	require.NoError(t, err)
	t.Cleanup(func() { _ = session.Close() })
	assert.Equal(t, plugin.Contract, c.hear(t).GetHello().GetContract())
	return c, session
}

func (c core) release(t *testing.T, epoch uint64, numbers ...uint64) {
	t.Helper()
	require.NoError(t, frame.Write(c.halt, &pluginv1alpha1.HaltToPlugin{
		Message: &pluginv1alpha1.HaltToPlugin_Release{Release: &pluginv1alpha1.Release{Epoch: epoch, DeviceNumbers: numbers}},
	}))
}

func (c core) registered(t *testing.T, numbers ...uint64) {
	t.Helper()
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_UnitRegistered{
		UnitRegistered: &pluginv1alpha1.UnitRegistered{Unit: "desk", DeviceNumbers: numbers, Epoch: 1},
	}})
}

func (c core) ping(t *testing.T, number uint64, nowNs int64) {
	t.Helper()
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_Ping{Ping: &pluginv1alpha1.Ping{Number: number, NowNs: nowNs}}})
}

func next(t *testing.T, session *plugin.Session) *plugin.Event {
	t.Helper()
	event, err := session.Next(t.Context())
	require.NoError(t, err)
	return event
}

// offer says that the unit desk has devices of these names.
func offer(t *testing.T, c core, session *plugin.Session, names ...string) {
	t.Helper()
	unit := &pluginv1alpha1.RegisterUnit{Unit: "desk"}
	for _, name := range names {
		of := "adam.garam.sh/command/v1alpha1"
		if strings.HasSuffix(name, ".arm") {
			of = "acme.example/arm/v1alpha1"
		}
		unit.Devices = append(unit.Devices, &pluginv1alpha1.DeviceOffer{Name: name, Kind: session.Kind(of)})
	}
	require.NoError(t, session.Register(unit))
	assert.NotNil(t, c.hear(t).GetRegisterUnit())
}

// register makes desk.command the device 7, with the epoch 1.
func register(t *testing.T, c core, session *plugin.Session) {
	t.Helper()
	offer(t, c, session, "desk.command")
	c.registered(t, 7)
	assert.NotNil(t, next(t, session).Message.GetUnitRegistered())
}

func act(t *testing.T, key string, epoch uint64) *pluginv1alpha1.CoreToPlugin {
	t.Helper()
	return actOn(t, 7, "desk.command", key, epoch)
}

func actOn(t *testing.T, number uint64, device, key string, epoch uint64) *pluginv1alpha1.CoreToPlugin {
	t.Helper()
	arguments, err := proto.Marshal(&commandv1alpha1.Start{Script: "true"})
	require.NoError(t, err)
	content, err := proto.Marshal(&corev1alpha1.ActionContent{Device: device, Type: "start", Arguments: arguments})
	require.NoError(t, err)
	return &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_Act{Act: &pluginv1alpha1.Act{
		Content: content,
		Envelope: &pluginv1alpha1.Envelope{
			RunId: "run", DeviceNumber: number, Epoch: epoch, ExpiresNs: math.MaxInt64, RepeatKey: key, Sending: 1,
		},
	}}}
}

// answered lets the session answer what the core said and returns the report on the action.
func answered(t *testing.T, c core, session *plugin.Session) *pluginv1alpha1.ActionReport {
	t.Helper()
	ctx, cancel := context.WithCancel(t.Context())
	var event *plugin.Event
	ended := make(chan struct{})
	go func() {
		defer close(ended)
		event, _ = session.Next(ctx)
	}()
	require.NoError(t, c.main.SetReadDeadline(time.Now().Add(5*time.Second)))
	report := c.hear(t).GetActionReport()
	cancel()
	<-ended
	assert.Nil(t, event)
	return report
}

func TestSession_AnAnswerToAHaltNamesAsManyStopsAsTheContractAllows(t *testing.T) {
	c, session := open(t, 8000)
	for _, tt := range []struct {
		given, named int
		more         bool
	}{{1, 1, false}, {64, 64, false}, {65, 64, true}} {
		var unconfirmed []*corev1alpha1.UnconfirmedStop
		for i := range tt.given {
			unconfirmed = append(unconfirmed, &corev1alpha1.UnconfirmedStop{RepeatKey: fmt.Sprintf("k-%d", i), Reason: "it has not ended"})
		}
		require.NoError(t, session.HaltDone(2, unconfirmed...))
		said := &pluginv1alpha1.HaltToCore{}
		require.NoError(t, frame.Read(c.halt, said))
		done := said.GetHaltDone()
		assert.Equal(t, uint64(2), done.GetEpoch())
		require.Len(t, done.GetUnconfirmed(), tt.named)
		assert.Equal(t, "k-0", done.GetUnconfirmed()[0].GetRepeatKey())
		assert.Equal(t, tt.more, done.GetMoreUnconfirmed())
	}
}

func TestSession_AReasonIsCutToWhatTheContractAllows(t *testing.T) {
	c, session := open(t, 8000)
	for _, tt := range []struct{ given, said string }{
		{strings.Repeat("a", 200), strings.Repeat("a", 200)},
		{strings.Repeat("a", 201), strings.Repeat("a", 200)},
		{strings.Repeat("가", 67), strings.Repeat("가", 66)},
	} {
		require.NoError(t, session.HaltDone(2, &corev1alpha1.UnconfirmedStop{RepeatKey: "k", Reason: tt.given}))
		said := &pluginv1alpha1.HaltToCore{}
		require.NoError(t, frame.Read(c.halt, said))
		assert.Equal(t, tt.said, said.GetHaltDone().GetUnconfirmed()[0].GetReason())
	}
}

func TestSession_AHaltOvertakesWhatWasSentBeforeIt(t *testing.T) {
	c, session := open(t, 8000)
	register(t, c, session)

	const before = 100
	for i := range before {
		c.say(t, act(t, fmt.Sprintf("k-%d", i), 1))
	}
	c.stop(t, 2)
	c.say(t, act(t, "after", 2))
	event := next(t, session)
	assert.Equal(t, uint64(2), event.Halt.GetEpoch())
	require.NoError(t, session.HaltDone(2))
	done := &pluginv1alpha1.HaltToCore{}
	require.NoError(t, frame.Read(c.halt, done))
	assert.Equal(t, uint64(2), done.GetHaltDone().GetEpoch())
	assert.Empty(t, done.GetHaltDone().GetUnconfirmed())
	assert.False(t, done.GetHaltDone().GetMoreUnconfirmed())

	event = next(t, session)
	require.NotNil(t, event.Action)
	assert.Equal(t, "after", event.Action.RepeatKey)
	for i := range before {
		report := c.hear(t).GetActionReport()
		assert.Equal(t, fmt.Sprintf("k-%d", i), report.GetRepeatKey())
		assert.Equal(t, corev1alpha1.EndReason_END_REASON_HALT, report.GetEnded().GetReason())
	}
}

func TestSession_AHaltComesBeforeWhatWasAlreadyRead(t *testing.T) {
	// One turn at a time: a goroutine that would read the halt does not get one before Next does.
	defer runtime.GOMAXPROCS(runtime.GOMAXPROCS(1))
	for range 20 {
		c, session := open(t, 8000)
		register(t, c, session)
		for i := range 60 {
			c.say(t, act(t, fmt.Sprintf("k-%d", i), 1))
		}
		require.NotNil(t, next(t, session).Action)
		// One is read by now, and waits.
		time.Sleep(time.Millisecond)
		c.stop(t, 2)
		assert.Equal(t, uint64(2), next(t, session).Halt.GetEpoch())
	}
}

func TestSession_AHaltComesBeforeAnActionThatWakesNext(t *testing.T) {
	c, session := open(t, 8000)
	register(t, c, session)
	// More than have room in the queue of answers.
	for epoch := range uint64(400) {
		event := make(chan *plugin.Event, 1)
		go func() {
			got, _ := session.Next(t.Context())
			event <- got
		}()
		time.Sleep(100 * time.Microsecond)
		c.stop(t, epoch+2)
		c.say(t, act(t, fmt.Sprintf("k-%d", epoch), epoch+1))
		require.Equal(t, epoch+2, (<-event).Halt.GetEpoch())
	}
	c.say(t, act(t, "after", 401))
	event := next(t, session)
	require.NotNil(t, event.Action)
	assert.Equal(t, "after", event.Action.RepeatKey)
}

func TestSession_AHaltSocketThatEndsOrBreaksLosesTheCore(t *testing.T) {
	halt, err := frame.Append(nil, &pluginv1alpha1.HaltToPlugin{
		Message: &pluginv1alpha1.HaltToPlugin_Halt{Halt: &pluginv1alpha1.Halt{Epoch: 300}},
	})
	require.NoError(t, err)
	for name, test := range map[string]struct {
		bytes []byte
		halts int
		why   error
	}{
		"ends":              {why: plugin.ErrCoreLost},
		"ends after halts":  {bytes: slices.Concat(halt, halt), halts: 2, why: plugin.ErrCoreLost},
		"ends in a frame":   {bytes: slices.Concat(halt, halt[:5]), halts: 1, why: io.ErrUnexpectedEOF},
		"a frame too long":  {bytes: []byte{0xff, 0, 0, 0}, why: frame.ErrTooLong},
		"not a halt at all": {bytes: []byte{0, 0, 0, 1, 0xff}, why: proto.Error},
	} {
		t.Run(name, func(t *testing.T) {
			c, session := open(t, 8000)
			_, err := c.halt.Write(test.bytes)
			require.NoError(t, err)
			require.NoError(t, c.halt.Close())
			for range test.halts {
				assert.Equal(t, uint64(300), next(t, session).Halt.GetEpoch())
			}
			// It stays so.
			for range 2 {
				_, err = session.Next(t.Context())
				require.ErrorIs(t, err, plugin.ErrCoreLost)
				require.ErrorIs(t, err, test.why)
			}
		})
	}
}

func TestSession_AHaltThatComesInPiecesIsWhole(t *testing.T) {
	c, session := open(t, 8000)
	numbers := make([]uint64, 5000)
	for i := range numbers {
		numbers[i] = math.MaxUint64
	}
	release, err := frame.Append(nil, &pluginv1alpha1.HaltToPlugin{
		Message: &pluginv1alpha1.HaltToPlugin_Release{Release: &pluginv1alpha1.Release{Epoch: 2, DeviceNumbers: numbers}},
	})
	require.NoError(t, err)
	go func() {
		for _, piece := range [][]byte{release[:2], release[2:9], release[9:]} {
			_, _ = c.halt.Write(piece)
			time.Sleep(10 * time.Millisecond)
		}
	}()
	assert.Len(t, next(t, session).Release.GetDeviceNumbers(), len(numbers))
}

func TestSession_APingIsAnsweredAndSetsTheClock(t *testing.T) {
	c, session := open(t, 8000)
	const nowNs = 5_000_000_000_000
	c.ping(t, 3, nowNs)
	ctx, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	_, err := session.Next(ctx)
	require.ErrorIs(t, err, context.DeadlineExceeded)
	assert.Equal(t, uint64(3), c.hear(t).GetPong().GetNumber())
	assert.GreaterOrEqual(t, session.NowNs(), int64(nowNs))
}

func TestSession_ACoreThatIsSilentOrGoneIsLost(t *testing.T) {
	_, session := open(t, 50)
	_, err := session.Next(t.Context())
	require.ErrorIs(t, err, plugin.ErrCoreLost)

	c, session := open(t, 8000)
	require.NoError(t, c.main.Close())
	_, err = session.Next(t.Context())
	require.ErrorIs(t, err, plugin.ErrCoreLost)
}

func TestOpen_SaysWhyTheCoreRefused(t *testing.T) {
	mainPlugin, mainCore := pair(t)
	haltPlugin, _ := pair(t)
	core{main: mainCore}.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_HelloRefused{
		HelloRefused: &pluginv1alpha1.HelloRefused{Reason: "no such contract"},
	}})
	_, err := plugin.Open(mainPlugin, haltPlugin, &pluginv1alpha1.Hello{}, nil)
	require.ErrorIs(t, err, plugin.ErrRefused)
	assert.ErrorContains(t, err, "no such contract")
}

func TestOpen_WaitsNoLongerThanItSays(t *testing.T) {
	haltPlugin, _ := pair(t)
	synctest.Test(t, func(t *testing.T) {
		mainPlugin, mainCore := net.Pipe()
		go func() { _, _ = io.Copy(io.Discard, mainCore) }()
		began := time.Now()
		_, err := plugin.Open(mainPlugin, haltPlugin, &pluginv1alpha1.Hello{}, nil)
		require.ErrorIs(t, err, plugin.ErrCoreLost)
		assert.Equal(t, 30*time.Second, time.Since(began))
		require.NoError(t, mainCore.Close())
	})
}

func TestSession_ACoreThatDoesNotReadHoldsUpNoHaltAndIsLost(t *testing.T) {
	c, session := open(t, 500)
	report := &pluginv1alpha1.ActionReport{RepeatKey: strings.Repeat("a", 64*1024)}
	var sent atomic.Int64
	failed := make(chan error, 1)
	go func() {
		for {
			if err := session.Report(report); err != nil {
				failed <- err
				return
			}
			sent.Add(1)
		}
	}()
	// The queue and the socket are full once the sender gets no further.
	for before := int64(-1); before != sent.Load(); time.Sleep(30 * time.Millisecond) {
		before = sent.Load()
	}
	require.Greater(t, sent.Load(), int64(200))

	c.ping(t, 1, 1)
	c.stop(t, 2)
	assert.Equal(t, uint64(2), next(t, session).Halt.GetEpoch())
	go func() {
		time.Sleep(50 * time.Millisecond)
		c.stop(t, 3)
	}()
	assert.Equal(t, uint64(3), next(t, session).Halt.GetEpoch())
	_, err := session.Next(t.Context())
	require.ErrorIs(t, err, plugin.ErrCoreLost)
	select {
	case err := <-failed:
		require.ErrorIs(t, err, plugin.ErrCoreLost)
	case <-time.After(5 * time.Second):
		require.Fail(t, "the sender waits for a core that is lost")
	}
}

func TestSession_AMessageThatIsTooLongIsTheSendersError(t *testing.T) {
	c, session := open(t, 8000)
	err := session.Report(&pluginv1alpha1.ActionReport{RepeatKey: strings.Repeat("a", frame.MaxSize)})
	require.ErrorIs(t, err, frame.ErrTooLong)
	require.NoError(t, session.Report(&pluginv1alpha1.ActionReport{RepeatKey: "k"}))
	assert.Equal(t, "k", c.hear(t).GetActionReport().GetRepeatKey())
}

func TestSession_CloseSendsWhatWaits(t *testing.T) {
	c, session := open(t, 8000)
	for range 100 {
		require.NoError(t, session.Report(&pluginv1alpha1.ActionReport{RepeatKey: "k"}))
	}
	require.NoError(t, session.Close())
	for range 100 {
		assert.Equal(t, "k", c.hear(t).GetActionReport().GetRepeatKey())
	}
	require.ErrorIs(t, session.Report(&pluginv1alpha1.ActionReport{}), plugin.ErrCoreLost)
}

func TestSession_AFrameErrorIsNamed(t *testing.T) {
	c, session := open(t, 8000)
	_, err := c.main.Write([]byte{0xff, 0, 0, 0})
	require.NoError(t, err)
	_, err = session.Next(t.Context())
	require.ErrorIs(t, err, plugin.ErrCoreLost)
	assert.ErrorIs(t, err, frame.ErrTooLong)
}

func TestSession_ThePastDoesNotSetTheClock(t *testing.T) {
	c, session := open(t, 8000)
	time.Sleep(30 * time.Millisecond)
	c.ping(t, 1, 2000)
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Millisecond)
	defer cancel()
	_, err := session.Next(ctx)
	require.ErrorIs(t, err, context.DeadlineExceeded)
	assert.Equal(t, uint64(1), c.hear(t).GetPong().GetNumber())
	assert.Greater(t, session.NowNs(), (50 * time.Millisecond).Nanoseconds())

	c.ping(t, 2, math.MaxInt64)
	ctx, cancel = context.WithTimeout(t.Context(), 30*time.Millisecond)
	defer cancel()
	_, err = session.Next(ctx)
	require.ErrorIs(t, err, context.DeadlineExceeded)
	assert.Equal(t, int64(math.MaxInt64), session.NowNs())
}

func TestSession_APingKeepsTheCoreFromBeingLost(t *testing.T) {
	c, session := open(t, 500)
	go func() {
		for number := range uint64(8) {
			c.ping(t, number, 0)
			time.Sleep(100 * time.Millisecond)
		}
	}()
	began := time.Now()
	_, err := session.Next(t.Context())
	require.ErrorIs(t, err, plugin.ErrCoreLost)
	assert.Greater(t, time.Since(began), 800*time.Millisecond)
}

func TestSession_WhatCameDuringLongWorkComesBeforeTheLossOfTheCore(t *testing.T) {
	c, session := open(t, 200)
	register(t, c, session)
	for number := range 3 {
		c.say(t, act(t, fmt.Sprintf("k-%d", number), 1))
	}
	c.ping(t, 1, 0)
	time.Sleep(300 * time.Millisecond)
	for number := range 3 {
		assert.Equal(t, fmt.Sprintf("k-%d", number), next(t, session).Action.RepeatKey)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 100*time.Millisecond)
	defer cancel()
	_, err := session.Next(ctx)
	require.ErrorIs(t, err, context.DeadlineExceeded)
}

func TestSession_ARelease(t *testing.T) {
	c, session := open(t, 8000)
	register(t, c, session)
	c.release(t, 2, 7)
	assert.Equal(t, uint64(2), next(t, session).Release.GetEpoch())
	c.say(t, act(t, "old", 1))
	assert.NotNil(t, answered(t, c, session).GetNotStarted())
	c.say(t, act(t, "new", 2))
	assert.Equal(t, "new", next(t, session).Action.RepeatKey)
}

func TestSession_AReleaseThatOvertakesTheRegistration(t *testing.T) {
	c, session := open(t, 8000)
	offer(t, c, session, "desk.command")
	c.release(t, 2, 7)
	assert.NotNil(t, next(t, session).Release)
	c.registered(t, 7)
	assert.NotNil(t, next(t, session).Message.GetUnitRegistered())
	c.say(t, act(t, "old", 1))
	assert.NotNil(t, answered(t, c, session).GetNotStarted())
	c.say(t, act(t, "new", 2))
	assert.Equal(t, "new", next(t, session).Action.RepeatKey)
}

func TestSession_NumbersDie(t *testing.T) {
	const gone = corev1alpha1.Outcome_OUTCOME_GONE
	tests := []struct {
		name string
		end  func(*testing.T, core, *plugin.Session)
	}{
		{"when the unit is taken out", func(t *testing.T, c core, session *plugin.Session) {
			c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_UnitTakenOut{
				UnitTakenOut: &pluginv1alpha1.UnitTakenOut{Unit: "desk"},
			}})
			assert.NotNil(t, next(t, session).Message.GetUnitTakenOut())
		}},
		{"when the unit is registered again", func(t *testing.T, c core, session *plugin.Session) {
			offer(t, c, session, "desk.command")
			c.registered(t, 8)
			assert.NotNil(t, next(t, session).Message.GetUnitRegistered())
			c.say(t, actOn(t, 8, "desk.command", "new", 1))
			assert.Equal(t, "new", next(t, session).Action.RepeatKey)
		}},
		{"when the unit is withdrawn", func(t *testing.T, c core, session *plugin.Session) {
			require.NoError(t, session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_WithdrawUnit{
				WithdrawUnit: &pluginv1alpha1.WithdrawUnit{Unit: "desk"},
			}}))
			assert.NotNil(t, c.hear(t).GetWithdrawUnit())
		}},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			c, session := open(t, 8000)
			register(t, c, session)
			c.say(t, act(t, "before", 1))
			assert.Equal(t, "before", next(t, session).Action.RepeatKey)
			tt.end(t, c, session)
			c.say(t, act(t, "after", 1))
			assert.Equal(t, gone, answered(t, c, session).GetEnded().GetOutcome())
		})
	}
}

func TestSession_AnswersBelongToTheRegistrationsInTheirOrder(t *testing.T) {
	c, session := open(t, 8000)
	offer(t, c, session, "desk.command")
	offer(t, c, session, "desk.command", "desk.other", "desk.third")
	offer(t, c, session, "desk.command", "desk.other")
	c.registered(t, 7)
	assert.NotNil(t, next(t, session).Message.GetUnitRegistered())
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_UnitRefused{
		UnitRefused: &pluginv1alpha1.UnitRefused{Unit: "desk"},
	}})
	assert.NotNil(t, next(t, session).Message.GetUnitRefused())
	c.registered(t, 8, 9)
	assert.NotNil(t, next(t, session).Message.GetUnitRegistered())
	c.say(t, actOn(t, 9, "desk.other", "k", 1))
	assert.Equal(t, "k", next(t, session).Action.RepeatKey)
}

func TestSession_ARegistrationWithdrawnBeforeItsAnswerHasNoNumbers(t *testing.T) {
	c, session := open(t, 8000)
	offer(t, c, session, "desk.command")
	require.NoError(t, session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_WithdrawUnit{
		WithdrawUnit: &pluginv1alpha1.WithdrawUnit{Unit: "desk"},
	}}))
	assert.NotNil(t, c.hear(t).GetWithdrawUnit())
	c.registered(t, 7)
	assert.NotNil(t, next(t, session).Message.GetUnitRegistered())
	c.say(t, act(t, "k", 1))
	assert.Equal(t, corev1alpha1.Outcome_OUTCOME_GONE, answered(t, c, session).GetEnded().GetOutcome())
}

func TestSession_ARegistrationThatDoesNotFitTheOffer(t *testing.T) {
	for _, numbers := range [][]uint64{{}, {7, 8}} {
		c, session := open(t, 8000)
		offer(t, c, session, "desk.command")
		c.registered(t, numbers...)
		_, err := session.Next(t.Context())
		require.ErrorIs(t, err, plugin.ErrBroken)
	}
	c, session := open(t, 8000)
	c.registered(t)
	_, err := session.Next(t.Context())
	require.ErrorIs(t, err, plugin.ErrBroken)
}

func (c core) cutOff(t *testing.T, key string) {
	t.Helper()
	require.NoError(t, frame.Write(c.halt, &pluginv1alpha1.HaltToPlugin{
		Message: &pluginv1alpha1.HaltToPlugin_CutOff{CutOff: &pluginv1alpha1.CutOff{Unit: "desk", RepeatKey: key, Sending: 1}},
	}))
}

func (c core) cancel(t *testing.T, key string) {
	t.Helper()
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_CancelSending{
		CancelSending: &pluginv1alpha1.CancelSending{Unit: "desk", RepeatKey: key, Sending: 1},
	}})
}

// piece sends a piece of one target, 0.
func (c core) piece(t *testing.T, key string, position uint64, last bool) {
	t.Helper()
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_TakePiece{TakePiece: &pluginv1alpha1.TakePiece{
		RepeatKey: key, Sending: 1,
		Piece: &corev1alpha1.Piece{Position: position, NextPosition: position + 1, Data: []byte{0x0a, 1, 0}, Last: last},
	}}})
}

// follow opens an output on the device 7 in the epoch 1.
func (c core) follow(t *testing.T, key string) {
	t.Helper()
	// The step is 20.
	content, err := proto.Marshal(&corev1alpha1.ActionContent{Device: "desk.arm", Type: "follow", Arguments: []byte{0x08, 20}})
	require.NoError(t, err)
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_Act{Act: &pluginv1alpha1.Act{
		Content: content,
		Envelope: &pluginv1alpha1.Envelope{
			RunId: "run", DeviceNumber: 7, Epoch: 1, ExpiresNs: math.MaxInt64, RepeatKey: key, Sending: 1,
		},
	}}})
}

// follow makes desk.arm the device 7, with the epoch 1, and opens an output on it for each of these
// keys.
func follow(t *testing.T, c core, session *plugin.Session, keys ...string) {
	t.Helper()
	offer(t, c, session, "desk.arm")
	c.registered(t, 7)
	assert.NotNil(t, next(t, session).Message.GetUnitRegistered())
	for _, key := range keys {
		c.follow(t, key)
		action := next(t, session).Action
		require.NotNil(t, action)
		assert.Equal(t, key, action.RepeatKey)
	}
}

func TestSession_ACutOvertakesThePiecesSentBeforeIt(t *testing.T) {
	c, session := open(t, 8000)
	follow(t, c, session, "k", "l")
	for position := range uint64(20) {
		c.piece(t, "k", position, false)
	}
	require.NotNil(t, next(t, session).Piece)
	c.cutOff(t, "k")
	// Of an output that is not open here there is nothing to cut.
	c.cutOff(t, "no-such-key")
	c.cancel(t, "k")
	c.piece(t, "l", 0, false)
	cut := next(t, session).Cut
	require.NotNil(t, cut)
	assert.Equal(t, "k", cut.RepeatKey)
	assert.Equal(t, uint32(1), cut.Sending)
	assert.Equal(t, corev1alpha1.EndReason_END_REASON_CANCEL, cut.End.GetReason())
	// The other 19 are gone. The cancel is passed on as that of any action, and l flows on.
	assert.NotNil(t, next(t, session).Message.GetCancelSending())
	piece := next(t, session).Piece
	require.NotNil(t, piece)
	assert.Equal(t, "l", piece.RepeatKey)
}

func TestSession_AnOutputThatIsCutOffBeforeItIsReadDoesNotStart(t *testing.T) {
	c, session := open(t, 8000)
	follow(t, c, session)
	c.follow(t, "k")
	for position := range uint64(5) {
		c.piece(t, "k", position, false)
	}
	c.cutOff(t, "k")
	c.cancel(t, "k")
	c.follow(t, "l")
	c.piece(t, "l", 0, false)
	// The cancel is passed on as that of any action, and l flows.
	assert.NotNil(t, next(t, session).Message.GetCancelSending())
	action := next(t, session).Action
	require.NotNil(t, action)
	assert.Equal(t, "l", action.RepeatKey)
	require.NotNil(t, next(t, session).Piece)
	report := c.hear(t).GetActionReport()
	assert.Equal(t, "k", report.GetRepeatKey())
	assert.Equal(t, corev1alpha1.EndReason_END_REASON_CANCEL, report.GetEnded().GetReason())
	require.NotNil(t, report.GetEnded().Position)
	assert.Zero(t, report.GetEnded().GetPosition())
}

func TestSession_AHaltCutsEveryOutputAndThenComesItself(t *testing.T) {
	c, session := open(t, 8000)
	follow(t, c, session, "k", "l")
	c.piece(t, "l", 0, true)
	require.NotNil(t, next(t, session).Piece)
	c.stop(t, 2)
	var cuts []string
	for range 2 {
		cut := next(t, session).Cut
		require.NotNil(t, cut)
		assert.Equal(t, corev1alpha1.EndReason_END_REASON_HALT, cut.End.GetReason())
		cuts = append(cuts, cut.RepeatKey)
	}
	assert.ElementsMatch(t, []string{"k", "l"}, cuts)
	assert.Equal(t, uint64(2), next(t, session).Halt.GetEpoch())
}

func TestSession_WhatThePluginSaysIsAppliedMakesRoomForMore(t *testing.T) {
	c, session := open(t, 8000)
	follow(t, c, session, "k")
	// Some more than fit into the bytes that may wait.
	for position := range uint64(33_000) {
		c.piece(t, "k", position, false)
		require.NotNil(t, next(t, session).Piece)
		if position%1000 == 0 {
			require.NoError(t, session.Report(&pluginv1alpha1.ActionReport{
				RepeatKey: "k", Sending: 1,
				Report: &pluginv1alpha1.ActionReport_Reached{Reached: &pluginv1alpha1.Reached{Position: position}},
			}))
			c.hear(t)
		}
	}
}

func TestSession_ACancelAloneEndsThePiecesToo(t *testing.T) {
	c, session := open(t, 8000)
	follow(t, c, session, "k", "l")
	c.cancel(t, "k")
	c.piece(t, "k", 0, false)
	c.piece(t, "l", 0, false)
	assert.NotNil(t, next(t, session).Message.GetCancelSending())
	piece := next(t, session).Piece
	require.NotNil(t, piece)
	assert.Equal(t, "l", piece.RepeatKey)
}

func TestSession_AReleaseCutsTheOutputsThatAreNotWhole(t *testing.T) {
	c, session := open(t, 8000)
	follow(t, c, session, "k", "l", "m")
	c.piece(t, "l", 0, true)
	require.NotNil(t, next(t, session).Piece)
	c.release(t, 2, 7)
	var cuts []string
	for range 2 {
		cut := next(t, session).Cut
		require.NotNil(t, cut)
		assert.Equal(t, corev1alpha1.EndReason_END_REASON_SENDER_GONE, cut.End.GetReason())
		cuts = append(cuts, cut.RepeatKey)
	}
	assert.ElementsMatch(t, []string{"k", "m"}, cuts)
	assert.Equal(t, uint64(2), next(t, session).Release.GetEpoch())
}

func TestSession_AnOutputWhoseEndWasReportedIsNotCut(t *testing.T) {
	c, session := open(t, 8000)
	follow(t, c, session, "k", "l")
	require.NoError(t, session.Report(&pluginv1alpha1.ActionReport{
		RepeatKey: "k", Sending: 1, Report: &pluginv1alpha1.ActionReport_Ended{Ended: &corev1alpha1.End{}},
	}))
	c.cutOff(t, "k")
	c.cutOff(t, "l")
	cut := next(t, session).Cut
	require.NotNil(t, cut)
	assert.Equal(t, "l", cut.RepeatKey)
}

func TestSession_APieceThatDoesNotPassEndsItsOutput(t *testing.T) {
	c, session := open(t, 8000)
	follow(t, c, session, "k")
	c.piece(t, "k", 1, false)
	cut := next(t, session).Cut
	require.NotNil(t, cut)
	assert.Equal(t, corev1alpha1.EndReason_END_REASON_INVALID, cut.End.GetReason())
}

func TestSession_AClickHoldsOnlyForWhatWasShownSinceTheLastChange(t *testing.T) {
	c, session := open(t, 8000)
	device := func(name, seenOn string) *pluginv1alpha1.DeviceOffer {
		return &pluginv1alpha1.DeviceOffer{Name: "desk." + name, Kind: session.Kind("adam.garam.sh/" + name + "/v1alpha1"), SeenOn: seenOn}
	}
	devices := []*pluginv1alpha1.DeviceOffer{device("pointer", "desk.monitor"), device("monitor", "")}
	require.NoError(t, session.Register(&pluginv1alpha1.RegisterUnit{Unit: "desk", Devices: devices}))
	c.hear(t)
	c.registered(t, 8, 7)
	next(t, session)
	show := func(sequence, generation uint64) {
		event := &corev1alpha1.StreamEvent{DeviceNumber: 7, Stream: "picture", Sequence: sequence, Generation: generation}
		require.NoError(t, session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_StreamPiece{StreamPiece: &pluginv1alpha1.StreamPiece{Event: event}}}))
		c.hear(t)
	}
	click := func(observation uint64) {
		arguments, err := proto.Marshal(&pointerv1alpha1.Click{At: &pointerv1alpha1.Position{X: 1, Y: 1}})
		require.NoError(t, err)
		content, err := proto.Marshal(&corev1alpha1.ActionContent{Device: "desk.pointer", Type: "click", Arguments: arguments, Observation: observation})
		require.NoError(t, err)
		c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_Act{Act: &pluginv1alpha1.Act{Content: content, Envelope: &pluginv1alpha1.Envelope{
			RunId: "run", DeviceNumber: 8, Epoch: 1, ExpiresNs: math.MaxInt64, RepeatKey: "k", Sending: 1,
		}}}})
	}
	refused := func(observation uint64) corev1alpha1.EndReason {
		click(observation)
		return answered(t, c, session).GetEnded().GetReason()
	}

	show(1, 0)
	show(2, 0)
	show(3, 0)
	click(1)
	assert.Equal(t, uint64(1), next(t, session).Action.Observation)

	session.Outdate(7)
	assert.Equal(t, corev1alpha1.EndReason_END_REASON_STALE, refused(3))
	assert.Equal(t, corev1alpha1.EndReason_END_REASON_INVALID, refused(4), "it was not shown yet")

	session.Taken(true, 7, 8)
	assert.Equal(t, corev1alpha1.EndReason_END_REASON_TAKEN, refused(3))
	session.Taken(false, 7, 8)
	assert.Equal(t, corev1alpha1.EndReason_END_REASON_STALE, refused(3))

	show(4, 1)
	click(4)
	assert.NotNil(t, next(t, session).Action)
}
