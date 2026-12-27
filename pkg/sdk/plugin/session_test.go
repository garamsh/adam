//go:build unix

package plugin_test

import (
	"context"
	"fmt"
	"math"
	"net"
	"os"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	commandv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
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
	session, err := plugin.Open(mainPlugin, haltPlugin, &pluginv1alpha1.Hello{Role: pluginv1alpha1.Role_ROLE_CONNECTION}, kinds)
	require.NoError(t, err)
	t.Cleanup(func() { _ = session.Close() })
	assert.Equal(t, plugin.Contract, c.hear(t).GetHello().GetContract())
	return c, session
}

func act(t *testing.T, key string, epoch uint64) *pluginv1alpha1.CoreToPlugin {
	t.Helper()
	arguments, err := proto.Marshal(&commandv1alpha1.Start{Script: "true"})
	require.NoError(t, err)
	content, err := proto.Marshal(&corev1alpha1.ActionContent{Device: "desk.command", Type: "start", Arguments: arguments})
	require.NoError(t, err)
	return &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_Act{Act: &pluginv1alpha1.Act{
		Content: content,
		Envelope: &pluginv1alpha1.Envelope{
			RunId: "run", DeviceNumber: 7, Epoch: epoch, ExpiresNs: math.MaxInt64, RepeatKey: key, Sending: 1,
		},
	}}}
}

func TestSession_AHaltOvertakesWhatWasSentBeforeIt(t *testing.T) {
	c, session := open(t, 8000)
	require.NoError(t, session.Register(&pluginv1alpha1.RegisterUnit{
		Unit:    "desk",
		Devices: []*pluginv1alpha1.DeviceOffer{{Name: "desk.command", Kind: session.Kind("adam.garam.sh/command/v1alpha1")}},
	}))
	assert.NotNil(t, c.hear(t).GetRegisterUnit())
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_UnitRegistered{
		UnitRegistered: &pluginv1alpha1.UnitRegistered{Unit: "desk", DeviceNumbers: []uint64{7}, Epoch: 1},
	}})
	event, err := session.Next(t.Context())
	require.NoError(t, err)
	assert.NotNil(t, event.Message.GetUnitRegistered())

	const before = 100
	for i := range before {
		c.say(t, act(t, fmt.Sprintf("k-%d", i), 1))
	}
	c.stop(t, 2)
	c.say(t, act(t, "after", 2))
	// The two sockets are read by two goroutines, so the halt is only sure to be ahead once it was
	// read; the actions stay unread meanwhile.
	time.Sleep(50 * time.Millisecond)

	event, err = session.Next(t.Context())
	require.NoError(t, err)
	assert.Equal(t, uint64(2), event.Halt.GetEpoch())
	require.NoError(t, session.HaltDone(2))
	done := &pluginv1alpha1.HaltToCore{}
	require.NoError(t, frame.Read(c.halt, done))
	assert.Equal(t, uint64(2), done.GetHaltDone().GetEpoch())

	event, err = session.Next(t.Context())
	require.NoError(t, err)
	require.NotNil(t, event.Action)
	assert.Equal(t, "after", event.Action.RepeatKey)
	for i := range before {
		report := c.hear(t).GetActionReport()
		assert.Equal(t, fmt.Sprintf("k-%d", i), report.GetRepeatKey())
		assert.Equal(t, corev1alpha1.EndReason_END_REASON_HALT, report.GetEnded().GetReason())
	}
}

func TestSession_APingIsAnsweredAndSetsTheClock(t *testing.T) {
	c, session := open(t, 8000)
	const nowNs = 5_000_000_000_000
	c.say(t, &pluginv1alpha1.CoreToPlugin{Message: &pluginv1alpha1.CoreToPlugin_Ping{Ping: &pluginv1alpha1.Ping{Number: 3, NowNs: nowNs}}})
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

func TestKey_IsNotPrinted(t *testing.T) {
	key := plugin.Key{}
	assert.Equal(t, "Key(..) Key(..) Key(..)", fmt.Sprintf("%v %+v %#v", key, key, key))
}
