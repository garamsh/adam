//go:build unix

// Command dice is a small plugin to copy from: a connection with one device of the kind `tools`, whose
// tool `roll` rolls a die and whose tool `rolls` reads what was rolled. docs/guide/plugin.md says how to build and attach it.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"log/slog"
	"math/rand/v2"
	"os"
	"os/signal"
	"strings"
	"syscall"

	"google.golang.org/protobuf/proto"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/plugin"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

const toolsKind = "adam.garam.sh/tools/v1alpha1"

func main() {
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGTERM, syscall.SIGINT)
	defer stop()
	if err := run(ctx); err != nil && ctx.Err() == nil {
		// It goes to the plugin's log in the body's folder.
		slog.Error("dice ended", "error", err)
		os.Exit(1)
	}
}

func run(ctx context.Context) error {
	// What the launcher gave this process. A plugin that is started by hand ends here.
	inherited, err := plugin.Inherit()
	if err != nil {
		return err
	}
	kinds, err := kind.Common()
	if err != nil {
		return err
	}
	// The settings are what the spec says under `settings`.
	file := inherited.Info.GetSettings().GetFields()["file"].GetStringValue()
	if file == "" {
		return errors.New("the setting `file` has to name the file to keep the rolls in")
	}
	session, err := plugin.Open(inherited.Main, inherited.Halt, &pluginv1alpha1.Hello{
		Program: "dice", Version: "1", Role: pluginv1alpha1.Role_ROLE_CONNECTION,
	}, map[string]*kind.Package{toolsKind: kinds[toolsKind]})
	if err != nil {
		return err
	}
	defer session.Close()

	// The name that the spec gives this plugin. Its devices have it in front of theirs.
	name := inherited.Info.GetPlugin()
	values, err := proto.Marshal(&toolsv1alpha1.Values{Server: "dice"})
	if err != nil {
		return err
	}
	if err := session.Register(&pluginv1alpha1.RegisterUnit{
		Unit: name,
		Devices: []*pluginv1alpha1.DeviceOffer{{
			Name: name + ".tools", Kind: session.Kind(toolsKind), Values: values, Limits: &corev1alpha1.DeviceLimits{},
		}},
		Reach: pluginv1alpha1.Reach_REACH_IN_BOX,
	}); err != nil {
		return err
	}

	d := &dice{session: session, unit: name, file: file, ends: map[sending]*corev1alpha1.End{}}
	for {
		// Next answers the core's pings too, so nothing slow runs in this loop: slow work needs a
		// goroutine of its own, and then a halt and a cancel have to stop it.
		event, err := session.Next(ctx)
		if err != nil {
			return err
		}
		if err := d.on(event); err != nil {
			return err
		}
	}
}

// sending names one sending of an action.
type sending struct {
	key    string
	number uint32
}

type dice struct {
	session *plugin.Session
	unit    string
	// file has a line for each roll.
	file string
	// ends are the ends that the core did not let go of yet. It may ask for them again.
	ends map[sending]*corev1alpha1.End
}

func (d *dice) on(event *plugin.Event) error {
	switch {
	case event.Halt != nil:
		// Every roll is over when Next returns, so there is nothing to stop.
		return d.session.HaltDone(event.Halt.GetEpoch())
	case event.Release != nil:
		return d.session.HaltDone(event.Release.GetEpoch())
	case event.Action != nil:
		return d.act(event.Action)
	}
	switch message := event.Message.GetMessage().(type) {
	case *pluginv1alpha1.CoreToPlugin_UnitRegistered:
		return d.sendTools(message.UnitRegistered.GetDeviceNumbers()[0])
	case *pluginv1alpha1.CoreToPlugin_UnitRefused:
		return fmt.Errorf("the core refused the unit: %s", message.UnitRefused.GetReason())
	case *pluginv1alpha1.CoreToPlugin_AskOpen:
		for _, open := range message.AskOpen.GetSendings() {
			if err := d.answer(sending{open.GetRepeatKey(), open.GetSending()}); err != nil {
				return err
			}
		}
	case *pluginv1alpha1.CoreToPlugin_ForgetActions:
		return d.forget(message.ForgetActions)
	case *pluginv1alpha1.CoreToPlugin_EraseActions:
		return d.erase(message.EraseActions)
	}
	return nil
}

// sendTools tells the brain which tools there are.
func (d *dice) sendTools(device uint64) error {
	data, err := proto.Marshal(&toolsv1alpha1.ToolList{Tools: []*toolsv1alpha1.Tool{
		{
			Name:            "roll",
			Description:     "Rolls one die and says the number.",
			ArgumentsSchema: `{"type":"object","properties":{"sides":{"type":"integer","minimum":2}},"required":["sides"]}`,
		},
		{
			Name:            "rolls",
			Description:     "Says every number that was rolled, the last one at the end.",
			ArgumentsSchema: `{"type":"object"}`,
			OnlyReads:       true,
		},
	}})
	if err != nil {
		return err
	}
	return d.session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_StreamPiece{
		StreamPiece: &pluginv1alpha1.StreamPiece{Event: &corev1alpha1.StreamEvent{
			DeviceNumber: device, Stream: "tools", Sequence: 1, HappenedNs: d.session.NowNs(), Data: data,
		}},
	}})
}

// act does one action, which the SDK has checked against the kind.
func (d *dice) act(action *receive.Action) error {
	end, err := d.call(action.Arguments)
	if err != nil {
		return err
	}
	end.EndedNs = d.session.NowNs()
	d.ends[sending{action.RepeatKey, action.Sending}] = end
	return d.session.Report(&pluginv1alpha1.ActionReport{
		RepeatKey: action.RepeatKey, Sending: action.Sending,
		Report: &pluginv1alpha1.ActionReport_Ended{Ended: end},
	})
}

func (d *dice) call(arguments []byte) (*corev1alpha1.End, error) {
	call := &toolsv1alpha1.Call{}
	if err := proto.Unmarshal(arguments, call); err != nil {
		return nil, err
	}
	var asked struct {
		Sides int `json:"sides"`
	}
	if err := json.Unmarshal([]byte(call.GetArguments()), &asked); err != nil {
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS, "the arguments do not fit the schema")
	}
	switch call.GetTool() {
	case "roll":
		if asked.Sides < 2 {
			return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS, "sides has to be 2 or more")
		}
		return done(d.roll(asked.Sides))
	case "rolls":
		rolls, err := os.ReadFile(d.file)
		if errors.Is(err, fs.ErrNotExist) {
			return done("nothing was rolled", nil)
		}
		return done(string(rolls), err)
	}
	return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_NO_TOOL, "there is no such tool")
}

func (d *dice) roll(sides int) (string, error) {
	rolls, err := os.OpenFile(d.file, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	if err != nil {
		return "", err
	}
	number := 1 + rand.IntN(sides)
	_, err = fmt.Fprintln(rolls, number)
	return fmt.Sprintf("rolled %d", number), errors.Join(err, rolls.Close())
}

// done is the end of a call that ran. An error is told to the model, which can act on it.
func done(text string, wrong error) (*corev1alpha1.End, error) {
	if wrong != nil {
		text = wrong.Error()
	}
	detail, err := proto.Marshal(&toolsv1alpha1.CallEnd{
		Parts:   []*toolsv1alpha1.Part{{What: &toolsv1alpha1.Part_Text{Text: text}}},
		IsError: wrong != nil,
	})
	return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_DONE, Detail: detail}, err
}

// failed is the end of a call that did not run.
func failed(why toolsv1alpha1.CallFailureReason, message string) (*corev1alpha1.End, error) {
	detail, err := proto.Marshal(&toolsv1alpha1.CallFailure{Reason: why})
	return &corev1alpha1.End{
		Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_KIND, Message: message, Detail: detail,
	}, err
}

// answer says what became of an action, when the core lost sight of it.
func (d *dice) answer(asked sending) error {
	answer := &pluginv1alpha1.OpenAnswer{
		RepeatKey: asked.key, Sending: asked.number,
		// This process does not know what one before it did.
		Answer: &pluginv1alpha1.OpenAnswer_Unknown{Unknown: &pluginv1alpha1.Unknown{}},
	}
	if end := d.ends[asked]; end != nil {
		answer.Answer = &pluginv1alpha1.OpenAnswer_Ended{Ended: end}
	}
	return d.session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_OpenAnswer{OpenAnswer: answer}})
}

// forget lets go of the ends that the core has written down.
func (d *dice) forget(forget *pluginv1alpha1.ForgetActions) error {
	for _, key := range forget.GetRepeatKeys() {
		for kept := range d.ends {
			if kept.key == key {
				delete(d.ends, kept)
			}
		}
	}
	return d.session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsForgotten{
		ActionsForgotten: &pluginv1alpha1.ActionsForgotten{Unit: d.unit, RepeatKeys: forget.GetRepeatKeys()},
	}})
}

// erase lets go of all that belongs to a conversation that was forgotten.
func (d *dice) erase(erase *pluginv1alpha1.EraseActions) error {
	for kept := range d.ends {
		if strings.HasPrefix(kept.key, erase.GetKeyPrefix()) {
			delete(d.ends, kept)
		}
	}
	return d.session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsErased{
		ActionsErased: &pluginv1alpha1.ActionsErased{Unit: d.unit, KeyPrefix: erase.GetKeyPrefix()},
	}})
}
