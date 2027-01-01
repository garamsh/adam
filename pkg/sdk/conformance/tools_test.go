//go:build unix

package conformance_test

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"sync"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/pkg/sdk/conformance"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/plugin"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

const toolsKind = "adam.garam.sh/tools/v1alpha1"

// TestMain lets the test binary be the programs under test too, so an example needs no binary of its own.
func TestMain(m *testing.M) {
	programs := map[string]func() error{
		"tools": runTools, "sandbox": runSandbox, "speaker": runSpeaker, "microphone": runMicrophone,
	}
	if len(os.Args) == 3 && os.Args[1] == "plugin" {
		err := programs[os.Args[2]]()
		if err != nil && !errors.Is(err, plugin.ErrCoreLost) {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		os.Exit(0)
	}
	os.Exit(m.Run())
}

// A connection written in Go passes the suite that the fake one in Rust passes.
func TestRun_AConnectionInGoPassesTheSuiteOfItsKind(t *testing.T) {
	conformance.Run(t, "tools", conformance.Subject{
		Arguments: []string{"plugin", "tools"},
		Settings:  map[string]string{"counter": "{folder}/counter"},
	})
}

var errCancelled, errHalted = errors.New("cancelled"), errors.New("halted")

// tools is a small connection with four tools of its own in place of a server.
type tools struct {
	session *plugin.Session
	counter string

	mu    sync.Mutex
	calls map[string]context.CancelCauseFunc
}

func runTools() error {
	session, info, err := openPlugin(toolsKind)
	if err != nil {
		return err
	}
	defer session.Close()
	return serveTools(session, info.GetPlugin(), info.GetSettings().GetFields()["counter"].GetStringValue())
}

// openPlugin opens the session of a connection that its body started, with one kind.
func openPlugin(kindName string) (*plugin.Session, *pluginv1alpha1.StartInfo, error) {
	inherited, err := plugin.Inherit()
	if err != nil {
		return nil, nil, err
	}
	session, err := openSession(inherited.Main, inherited.Halt, kindName)
	return session, inherited.Info, err
}

func openSession(main, halt net.Conn, kindName string) (*plugin.Session, error) {
	packages, err := kind.Common()
	if err != nil {
		return nil, err
	}
	hello := &pluginv1alpha1.Hello{Program: "example", Role: pluginv1alpha1.Role_ROLE_CONNECTION}
	return plugin.Open(main, halt, hello, map[string]*kind.Package{kindName: packages[kindName]})
}

// serveTools offers the tools as the one device of the connection, until the core is lost.
func serveTools(session *plugin.Session, connection, counter string) error {
	c := &tools{session: session, counter: counter, calls: map[string]context.CancelCauseFunc{}}
	err := session.Register(&pluginv1alpha1.RegisterUnit{
		Unit:    connection,
		Reach:   pluginv1alpha1.Reach_REACH_ELSEWHERE,
		Devices: []*pluginv1alpha1.DeviceOffer{{Name: connection + ".tools", Kind: session.Kind(toolsKind)}},
	})
	for err == nil {
		var event *plugin.Event
		if event, err = session.Next(context.Background()); err == nil {
			err = c.on(event)
		}
	}
	return err
}

func (c *tools) on(event *plugin.Event) error {
	switch {
	case event.Halt != nil:
		c.stop(errHalted, "")
		return c.session.HaltDone(event.Halt.GetEpoch())
	case event.Release != nil:
		return c.session.HaltDone(event.Release.GetEpoch())
	case event.Action != nil:
		ctx, cancel := context.WithCancelCause(context.Background())
		c.mu.Lock()
		c.calls[event.Action.RepeatKey] = cancel
		c.mu.Unlock()
		go c.call(ctx, event.Action)
		return nil
	}
	switch m := event.Message.GetMessage().(type) {
	case *pluginv1alpha1.CoreToPlugin_UnitRegistered:
		return c.tellList(m.UnitRegistered.GetDeviceNumbers()[0])
	case *pluginv1alpha1.CoreToPlugin_CancelSending:
		c.stop(errCancelled, m.CancelSending.GetRepeatKey())
	default:
		// The server does not tell what became of a call whose answer was lost.
		return answerForgetful(c.session, event.Message)
	}
	return nil
}

// answerForgetful answers for a connection that cannot tell what became of an action.
func answerForgetful(session *plugin.Session, message *pluginv1alpha1.CoreToPlugin) error {
	switch m := message.GetMessage().(type) {
	case *pluginv1alpha1.CoreToPlugin_AskOpen:
		for _, open := range m.AskOpen.GetSendings() {
			answer := &pluginv1alpha1.OpenAnswer{
				RepeatKey: open.GetRepeatKey(), Sending: open.GetSending(),
				Answer: &pluginv1alpha1.OpenAnswer_Unknown{Unknown: &pluginv1alpha1.Unknown{}},
			}
			if err := session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_OpenAnswer{OpenAnswer: answer}}); err != nil {
				return err
			}
		}
	case *pluginv1alpha1.CoreToPlugin_ForgetActions:
		forgotten := &pluginv1alpha1.ActionsForgotten{Unit: m.ForgetActions.GetUnit(), RepeatKeys: m.ForgetActions.GetRepeatKeys()}
		return session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsForgotten{ActionsForgotten: forgotten}})
	case *pluginv1alpha1.CoreToPlugin_EraseActions:
		erased := &pluginv1alpha1.ActionsErased{Unit: m.EraseActions.GetUnit(), KeyPrefix: m.EraseActions.GetKeyPrefix()}
		return session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsErased{ActionsErased: erased}})
	}
	return nil
}

func (c *tools) tellList(number uint64) error {
	list := &toolsv1alpha1.ToolList{}
	for _, name := range []string{"echo", "count", "fail", "slow"} {
		list.Tools = append(list.Tools, &toolsv1alpha1.Tool{Name: name, ArgumentsSchema: `{"type":"object"}`})
	}
	data, err := proto.Marshal(list)
	if err != nil {
		return err
	}
	piece := &pluginv1alpha1.StreamPiece{Event: &corev1alpha1.StreamEvent{DeviceNumber: number, Stream: "tools", Sequence: 1, Data: data}}
	return c.session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_StreamPiece{StreamPiece: piece}})
}

// stop ends the call under this key, or all of them.
func (c *tools) stop(why error, key string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	for of, cancel := range c.calls {
		if key == "" || of == key {
			cancel(why)
		}
	}
}

func (c *tools) call(ctx context.Context, action *receive.Action) {
	end := c.do(ctx, action)
	c.mu.Lock()
	delete(c.calls, action.RepeatKey)
	c.mu.Unlock()
	// When the core is lost, Next says so.
	_ = c.session.Report(&pluginv1alpha1.ActionReport{
		RepeatKey: action.RepeatKey, Sending: action.Sending,
		Report: &pluginv1alpha1.ActionReport_Ended{Ended: end},
	})
}

func (c *tools) do(ctx context.Context, action *receive.Action) *corev1alpha1.End {
	call := &toolsv1alpha1.Call{}
	if err := proto.Unmarshal(action.Arguments, call); err != nil {
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS)
	}
	var arguments map[string]any
	if json.Unmarshal([]byte(call.GetArguments()), &arguments) != nil || arguments == nil {
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS)
	}
	switch call.GetTool() {
	case "echo":
		return answer(call.GetArguments(), false)
	case "fail":
		return answer("it does not work", true)
	case "count":
		lines, err := count(c.counter)
		if err != nil {
			return answer(err.Error(), true)
		}
		return answer(fmt.Sprint(lines), false)
	case "slow":
		ms, _ := arguments["ms"].(float64)
		select {
		case <-time.After(time.Duration(ms) * time.Millisecond):
			return answer("slept", false)
		case <-ctx.Done():
			reason := corev1alpha1.EndReason_END_REASON_CANCEL
			if errors.Is(context.Cause(ctx), errHalted) {
				reason = corev1alpha1.EndReason_END_REASON_HALT
			}
			return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_UNCERTAIN, Reason: reason}
		}
	}
	return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_NO_TOOL)
}

func count(path string) (int, error) {
	file, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	if err != nil {
		return 0, err
	}
	if _, err := file.WriteString("call\n"); err != nil {
		return 0, errors.Join(err, file.Close())
	}
	if err := file.Close(); err != nil {
		return 0, err
	}
	lines, err := os.ReadFile(path)
	return bytes.Count(lines, []byte("\n")), err
}

func answer(text string, isError bool) *corev1alpha1.End {
	detail, err := proto.Marshal(&toolsv1alpha1.CallEnd{
		Parts:   []*toolsv1alpha1.Part{{What: &toolsv1alpha1.Part_Text{Text: text}}},
		IsError: isError,
	})
	if err != nil {
		return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_UNCERTAIN, Message: err.Error()}
	}
	return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_DONE, Detail: detail}
}

func failed(reason toolsv1alpha1.CallFailureReason) *corev1alpha1.End {
	detail, _ := proto.Marshal(&toolsv1alpha1.CallFailure{Reason: reason})
	return &corev1alpha1.End{
		Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_KIND, Detail: detail,
	}
}
