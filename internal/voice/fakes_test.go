package voice_test

import (
	"context"
	"fmt"
	"log/slog"
	"slices"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/voice"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	microphonev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/microphone/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	speakerv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/speaker/v1alpha1"
	textv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

const (
	microphoneNumber = 1
	speakerNumber    = 2
	// maxAhead is one second.
	maxAhead = voice.Rate
)

// core is the core of a test. It stores each write at once, unless diskFull is set.
type core struct {
	events chan *plugin.Event

	mu       sync.Mutex
	sent     []*pluginv1.PluginToCore
	writes   []*pluginv1.StateWrite
	halts    []uint64
	diskFull bool
	// slow is how long each report takes to send.
	slow time.Duration
}

func (c *core) Next(ctx context.Context) (*plugin.Event, error) {
	select {
	case event := <-c.events:
		return event, nil
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

func (c *core) Send(message *pluginv1.PluginToCore) error {
	if message.GetBrainReport() != nil {
		time.Sleep(c.slow)
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	write := message.GetStateWrite()
	if write == nil {
		c.sent = append(c.sent, message)
		return nil
	}
	c.writes = append(c.writes, write)
	answer := &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateStored{StateStored: &pluginv1.StateStored{}}}
	if c.diskFull {
		answer = &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateRefused{StateRefused: &pluginv1.StateRefused{Refusal: pluginv1.StateRefusal_STATE_REFUSAL_DISK_FULL}}}
	}
	go func() { c.events <- &plugin.Event{Message: answer} }()
	return nil
}

func (c *core) HaltDone(epoch uint64, _ ...*corev1.UnconfirmedStop) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.halts = append(c.halts, epoch)
	return nil
}

func (c *core) tell(message *pluginv1.CoreToPlugin) {
	c.events <- &plugin.Event{Message: message}
	synctest.Wait()
}

func (c *core) halt(epoch uint64) {
	c.events <- &plugin.Event{Halt: &pluginv1.Halt{Epoch: epoch}}
	synctest.Wait()
}

func (c *core) release(epoch uint64) {
	c.events <- &plugin.Event{Release: &pluginv1.Release{Epoch: epoch}}
	synctest.Wait()
}

func (c *core) bodyState(halted bool) {
	c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_BodyState{BodyState: &pluginv1.BodyState{Halted: halted}}})
}

func (c *core) input(input *pluginv1.Input) {
	c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_Input{Input: input}})
}

func (c *core) say(number uint64, text string) {
	c.input(&pluginv1.Input{Number: number, What: &pluginv1.Input_Said{Said: &pluginv1.HostSaid{Source: "a person", Heard: &textv1.Heard{Text: text}}}})
}

func (c *core) devices(devices ...*corev1.Device) {
	c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_DeviceList{DeviceList: &pluginv1.DeviceList{Devices: devices}}})
}

func (c *core) hear(t *testing.T, samples []byte) {
	c.stream(t, microphoneNumber, "sound", samples)
}

func (c *core) stream(t *testing.T, number uint64, stream string, samples []byte) {
	data, err := proto.Marshal(&microphonev1.Sound{Samples: samples})
	require.NoError(t, err)
	c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StreamEvent{StreamEvent: &corev1.StreamEvent{DeviceNumber: number, Stream: stream, Data: data}}})
}

func (c *core) reached(key string, position uint64) {
	c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_OutputReached{OutputReached: &pluginv1.OutputReached{RepeatKey: key, Position: position}}})
}

func (c *core) end(key string, outcome corev1.Outcome, position uint64) {
	c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionEnd{ActionEnd: &pluginv1.ActionEnd{RepeatKey: key, End: &corev1.End{Outcome: outcome, Position: &position}}}})
}

func (c *core) setDiskFull(full bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.diskFull = full
}

// all returns what was sent of one type of message.
func all[T any](c *core, get func(*pluginv1.PluginToCore) *T) []*T {
	c.mu.Lock()
	defer c.mu.Unlock()
	var found []*T
	for _, message := range c.sent {
		if m := get(message); m != nil {
			found = append(found, m)
		}
	}
	return found
}

func (c *core) actions() []*pluginv1.SendAction {
	return all(c, (*pluginv1.PluginToCore).GetSendAction)
}

func (c *core) uses() []*pluginv1.ModelUseReport {
	return all(c, (*pluginv1.PluginToCore).GetModelUseReport)
}

func (c *core) cancelled() []string {
	var keys []string
	for _, cancel := range all(c, (*pluginv1.PluginToCore).GetCancelAction) {
		keys = append(keys, cancel.GetRepeatKey())
	}
	return keys
}

// doing is the last report.
func (c *core) doing(t *testing.T) *pluginv1.BrainReport {
	reports := all(c, (*pluginv1.PluginToCore).GetBrainReport)
	require.NotEmpty(t, reports)
	return reports[len(reports)-1]
}

func (c *core) stateWrites() []*pluginv1.StateWrite {
	c.mu.Lock()
	defer c.mu.Unlock()
	return slices.Clone(c.writes)
}

// finished are the inputs that the records hold.
func (c *core) finished() []uint64 {
	var numbers []uint64
	for _, write := range c.stateWrites() {
		numbers = append(numbers, write.GetHeldInputs()...)
	}
	return numbers
}

type heardPiece struct {
	from, to uint64
	samples  []byte
	last     bool
}

// pieces are those of one play, in the order they came.
func (c *core) pieces(t *testing.T, key string) []heardPiece {
	var pieces []heardPiece
	for _, sent := range all(c, (*pluginv1.PluginToCore).GetSendPiece) {
		if sent.GetRepeatKey() != key {
			continue
		}
		sound := &speakerv1.Sound{}
		require.NoError(t, proto.Unmarshal(sent.GetPiece().GetData(), sound))
		pieces = append(pieces, heardPiece{sent.GetPiece().GetPosition(), sent.GetPiece().GetNextPosition(), sound.GetSamples(), sent.GetPiece().GetLast()})
	}
	return pieces
}

// api is the API of a test. Each conversation goes to opened, or fails with the next of failures.
type api struct {
	mu            sync.Mutex
	failures      []error
	setups        []voice.Setup
	conversations []*conversation
}

func (a *api) Open(_ context.Context, setup voice.Setup) (voice.Conversation, error) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.setups = append(a.setups, setup)
	if len(a.failures) > 0 {
		failure := a.failures[0]
		a.failures = a.failures[1:]
		return nil, failure
	}
	c := &conversation{events: make(chan voice.Event), broken: make(chan struct{})}
	a.conversations = append(a.conversations, c)
	return c, nil
}

func (a *api) tries() int {
	a.mu.Lock()
	defer a.mu.Unlock()
	return len(a.setups)
}

// now is the conversation that was opened last.
func (a *api) now(t *testing.T) *conversation {
	a.mu.Lock()
	defer a.mu.Unlock()
	require.NotEmpty(t, a.conversations)
	return a.conversations[len(a.conversations)-1]
}

type conversation struct {
	events chan voice.Event
	broken chan struct{}

	mu       sync.Mutex
	commands []voice.Command
	closed   bool
}

func (c *conversation) Next(ctx context.Context) (voice.Event, error) {
	select {
	case event := <-c.events:
		return event, nil
	case <-c.broken:
		return nil, &voice.Failure{Reason: "broken"}
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

func (c *conversation) Send(_ context.Context, command voice.Command) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.commands = append(c.commands, command)
	return nil
}

func (c *conversation) Close() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.closed = true
}

func (c *conversation) tell(events ...voice.Event) {
	for _, event := range events {
		c.events <- event
	}
	synctest.Wait()
}

// told returns what the API was told since the last call.
func (c *conversation) told() []voice.Command {
	c.mu.Lock()
	defer c.mu.Unlock()
	commands := c.commands
	c.commands = nil
	return commands
}

func device(t *testing.T, number uint64, kind string, values proto.Message) *corev1.Device {
	encoded, err := proto.Marshal(values)
	require.NoError(t, err)
	d := &corev1.Device{Number: number, Name: fmt.Sprintf("sound.%d", number), Kind: &corev1.KindVersion{Name: kind}, Values: encoded, Epoch: 7, Reachable: true}
	if kind == voice.SpeakerKind {
		d.Limits = &corev1.DeviceLimits{MaxAhead: maxAhead}
	}
	return d
}

func microphone(t *testing.T) *corev1.Device {
	return device(t, microphoneNumber, voice.MicrophoneKind, &microphonev1.Values{Format: &microphonev1.Format{Rate: voice.Rate, Channels: 1}})
}

func speaker(t *testing.T) *corev1.Device {
	return device(t, speakerNumber, voice.SpeakerKind, &speakerv1.Values{Formats: []*speakerv1.Format{{Rate: 48_000, Channels: 2}, {Rate: voice.Rate, Channels: 1}}})
}

func settings() *pluginv1.BrainSettings {
	return &pluginv1.BrainSettings{
		Instructions: "Be kind.",
		Models:       []*pluginv1.Model{{Provider: "other", Name: "x"}, {Provider: "talks", Name: "m", MaxAnswerTokens: 1000}},
	}
}

func config() voice.Config {
	ids := 0
	return voice.Config{
		Settings: settings(),
		Provider: "talks",
		RunID:    "run",
		NewID:    func() string { ids++; return fmt.Sprintf("play%d", ids) },
		Jitter:   func() float64 { return 1 },
		Log:      slog.New(slog.DiscardHandler),
	}
}

// begin runs a brain in the bubble of the test up to CaughtUp. before is said between BrainStart and
// the devices.
func begin(t *testing.T, a *api, before ...*pluginv1.CoreToPlugin) *core {
	return beginWith(t, a, []*corev1.Device{microphone(t), speaker(t)}, before...)
}

func beginWith(t *testing.T, a *api, devices []*corev1.Device, before ...*pluginv1.CoreToPlugin) *core {
	return beginOn(t, &core{events: make(chan *plugin.Event)}, a, devices, before...)
}

func beginOn(t *testing.T, c *core, a *api, devices []*corev1.Device, before ...*pluginv1.CoreToPlugin) *core {
	service, err := voice.NewService(c, a, config())
	require.NoError(t, err)
	ctx, cancel := context.WithCancel(t.Context())
	ended := make(chan error, 1)
	go func() { ended <- service.Run(ctx) }()
	t.Cleanup(func() {
		cancel()
		require.ErrorIs(t, <-ended, context.Canceled)
	})
	c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_BrainStart{BrainStart: &pluginv1.BrainStart{KeyPrefix: "v-", NextRecord: 5}}})
	for _, message := range before {
		c.tell(message)
	}
	c.bodyState(false)
	c.devices(devices...)
	c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_CaughtUp{CaughtUp: &pluginv1.CaughtUp{}}})
	return c
}

// sound is so many samples of one value.
func sound(value byte, samples int) []byte {
	return slices.Repeat([]byte{value, 0}, samples)
}
