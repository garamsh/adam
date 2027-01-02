package brain_test

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"regexp"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/brain"
	commandv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1beta1"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1beta1"
	filesv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1beta1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1beta1"
	textv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1beta1"
	toolsv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

const (
	keyPrefix = "k-"
	// settle is how long nothing may happen before the brain counts as waiting.
	settle = 25 * time.Millisecond
)

var errKilled = errors.New("killed")

// world is the core, the devices and the clock as far as a brain sees them. It outlives the brains
// that connect to it, as a core does.
type world struct {
	t  *testing.T
	mu sync.Mutex

	now    int64
	timers []timer
	events int
	// busy counts model calls under way, and silent those of them that will not end by themselves.
	busy   int
	silent int

	conn *conn

	// The state that the core keeps.
	snapshot   []byte
	records    [][]byte
	nextRecord uint64
	writes     int
	stored     [][]byte
	inputs     []*pluginv1.Input
	lastInput  uint64
	halted     bool

	devices []*corev1.Device
	lists   map[uint64][]byte

	actions map[string]*fakeAction
	settled map[string]bool
	files   map[string]string
	ran     []string
	said    []saying
	reports []*pluginv1.BrainReport
	uses    []*corev1.ModelUse
	part    []byte

	// killAt stops the brain at the write of that number, before or after it is stored.
	killAt    int
	killAfter bool
	// refusals is how many records are still refused as if the disk were full, and refusedAt
	// holds the time of each refusal.
	refusals  int
	refusedAt []int64

	// onSend runs when an action of this command script, text or file is first sent.
	onSend map[string]func()
	// onStored runs after a record was stored that match says yes to.
	onStored []hook
	// hangs are actions that run until they are cancelled. sends are the keys that the brain sent,
	// also those that were refused, and cancels those it asked to stop.
	hangs   map[string]bool
	sends   []string
	cancels []string
	// loses are commands that the core takes and never passes on.
	loses map[string]bool
	// lost are files of which the next write ends uncertain without having happened.
	lost map[string]bool
	// large is the length of what a tool server answers, when it is not small.
	large int
	// noWrite and links are files without write right, and paths through a link.
	noWrite map[string]bool
	links   map[string]string
	// violations are things that no brain may do.
	violations []string
}

type hook struct {
	match func(record []byte, inputs []uint64) bool
	run   func()
}

type timer struct {
	at   int64
	fire func()
	// ofCall is set for the timers of a call of the model.
	ofCall bool
}

type saying struct {
	key     string
	text    string
	purpose textv1.Purpose
	cause   textv1.Cause
	answers []uint64
}

type fakeAction struct {
	script string
	end    *corev1.End
	output []byte
}

type conn struct {
	w     *world
	queue []brain.Message
	wake  chan struct{}
	dead  chan struct{}
}

func newWorld(t *testing.T) *world {
	w := &world{
		t:          t,
		now:        1_000_000_000,
		nextRecord: 1,
		lists:      map[uint64][]byte{},
		actions:    map[string]*fakeAction{},
		settled:    map[string]bool{},
		files:      map[string]string{},
		onSend:     map[string]func(){},
		noWrite:    map[string]bool{},
		hangs:      map[string]bool{},
		loses:      map[string]bool{},
		lost:       map[string]bool{},
		links:      map[string]string{},
	}
	w.devices = []*corev1.Device{
		device(t, 1, "shell", "command/v1beta1", &commandv1.Values{Os: "linux", Shell: "bash", User: "bot", Folder: "/work"}),
		device(t, 2, "disk", "files/v1beta1", nil),
		device(t, 3, "chat", "text/v1beta1", nil),
	}
	return w
}

func device(t *testing.T, number uint64, name, kind string, values proto.Message) *corev1.Device {
	d := &corev1.Device{Number: number, Name: name, Kind: &corev1.KindVersion{Name: "adam.garam.sh/" + kind, Minor: 1}}
	if values != nil {
		data, err := proto.Marshal(values)
		require.NoError(t, err)
		d.Values = data
	}
	return d
}

// NowNs implements brain.Clock.
func (w *world) NowNs() int64 {
	w.mu.Lock()
	defer w.mu.Unlock()
	return w.now
}

// After implements brain.Clock.
func (w *world) After(d time.Duration) <-chan time.Time {
	ch := make(chan time.Time, 1)
	w.mu.Lock()
	defer w.mu.Unlock()
	w.events++
	w.timers = append(w.timers, timer{at: w.now + d.Nanoseconds(), ofCall: setByACall(), fire: func() { ch <- time.Time{} }})
	return ch
}

// setByACall says whether the caller of After is a call of the model, which sets the limits of its
// silence and of its task's time.
func setByACall() bool {
	// Skips Callers, this function and After.
	callers := make([]uintptr, 1)
	runtime.Callers(3, callers)
	frame, _ := runtime.CallersFrames(callers).Next()
	return strings.HasSuffix(frame.Function, ".(*service).callOnce")
}

// advance moves the clock to the next timer that may fire and fires it. A timer of a call may fire
// only while a call is silent: a call that will end by itself takes no time here, also when the
// machine is so busy that it has not begun yet.
func (w *world) advance() bool {
	w.mu.Lock()
	defer w.mu.Unlock()
	next := -1
	for i, t := range w.timers {
		if t.ofCall && w.silent == 0 {
			continue
		}
		if next < 0 || t.at < w.timers[next].at {
			next = i
		}
	}
	if next < 0 {
		return false
	}
	t := w.timers[next]
	w.timers = slices.Delete(w.timers, next, next+1)
	w.now = max(w.now, t.at)
	w.events++
	t.fire()
	return true
}

// Next implements brain.Core.
func (c *conn) Next(ctx context.Context) (brain.Message, error) {
	for {
		c.w.mu.Lock()
		if len(c.queue) > 0 {
			m := c.queue[0]
			c.queue = c.queue[1:]
			c.w.events++
			c.w.mu.Unlock()
			return m, nil
		}
		c.w.mu.Unlock()
		select {
		case <-c.wake:
		case <-c.dead:
			return brain.Message{}, errKilled
		case <-ctx.Done():
			return brain.Message{}, ctx.Err()
		}
	}
}

// Send implements brain.Core.
func (c *conn) Send(message *pluginv1.PluginToCore) error {
	w := c.w
	w.mu.Lock()
	defer w.mu.Unlock()
	select {
	case <-c.dead:
		return errKilled
	default:
	}
	w.events++
	switch m := proto.Clone(message).(*pluginv1.PluginToCore).GetMessage().(type) {
	case *pluginv1.PluginToCore_StateWrite:
		return w.write(m.StateWrite)
	case *pluginv1.PluginToCore_AskAction:
		w.ask(m.AskAction)
	case *pluginv1.PluginToCore_SendAction:
		w.send(m.SendAction)
	case *pluginv1.PluginToCore_CancelAction:
		w.cancels = append(w.cancels, m.CancelAction.GetRepeatKey())
		w.cancelAction(m.CancelAction.GetRepeatKey())
	case *pluginv1.PluginToCore_BrainReport:
		w.reports = append(w.reports, m.BrainReport)
	case *pluginv1.PluginToCore_ModelUseReport:
		w.uses = append(w.uses, m.ModelUseReport.GetUse())
	}
	return nil
}

func (w *world) push(message *pluginv1.CoreToPlugin) {
	w.pushMessage(brain.Message{From: message})
}

func (w *world) pushMessage(m brain.Message) {
	if w.conn == nil {
		return
	}
	select {
	case <-w.conn.dead:
		return
	default:
	}
	w.conn.queue = append(w.conn.queue, m)
	select {
	case w.conn.wake <- struct{}{}:
	default:
	}
}

func (w *world) kill() {
	select {
	case <-w.conn.dead:
	default:
		close(w.conn.dead)
	}
}

func (w *world) write(write *pluginv1.StateWrite) error {
	w.part = append(w.part, write.GetPart().GetData()...)
	if !write.GetPart().GetLast() {
		return nil
	}
	data := w.part
	w.part = nil
	w.writes++
	if w.writes == w.killAt && !w.killAfter {
		w.kill()
		return errKilled
	}
	var hooks []func()
	switch what := write.GetWhat().(type) {
	case *pluginv1.StateWrite_Record:
		if w.refusals > 0 {
			w.refusals--
			w.refusedAt = append(w.refusedAt, w.now)
			w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateRefused{StateRefused: &pluginv1.StateRefused{Refusal: pluginv1.StateRefusal_STATE_REFUSAL_DISK_FULL}}})
			return nil
		}
		if what.Record != w.nextRecord {
			w.violations = append(w.violations, fmt.Sprintf("record %d where %d is next", what.Record, w.nextRecord))
		}
		w.records = append(w.records, data)
		w.stored = append(w.stored, data)
		w.nextRecord++
		w.inputs = slices.DeleteFunc(w.inputs, func(i *pluginv1.Input) bool { return slices.Contains(write.GetHeldInputs(), i.GetNumber()) })
		for _, key := range write.GetSettledKeys() {
			w.settled[key] = true
		}
		for i := 0; i < len(w.onStored); i++ {
			if w.onStored[i].match(data, write.GetHeldInputs()) {
				hooks = append(hooks, w.onStored[i].run)
				w.onStored = slices.Delete(w.onStored, i, i+1)
				i--
			}
		}
	case *pluginv1.StateWrite_SnapshotUpTo:
		w.snapshot, w.records = data, nil
		w.stored = append(w.stored, data)
	}
	if w.writes == w.killAt {
		w.kill()
	}
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateStored{StateStored: &pluginv1.StateStored{}}})
	for _, run := range hooks {
		run()
	}
	if w.writes == w.killAt {
		return errKilled
	}
	return nil
}

func (w *world) ask(ask *pluginv1.AskAction) {
	key := ask.GetRepeatKey()
	state := &pluginv1.ActionState{RepeatKey: key}
	action := w.actions[key]
	if w.settled[key] {
		w.violations = append(w.violations, "asked about the settled key "+key)
	}
	switch {
	case action == nil || w.settled[key]:
		state.State = &pluginv1.ActionState_NotStarted{NotStarted: &pluginv1.NotStarted{}}
	case action.end != nil:
		state.State = &pluginv1.ActionState_Ended{Ended: action.end}
	default:
		state.State = &pluginv1.ActionState_Running{Running: &pluginv1.Running{}}
	}
	if action != nil && action.end == nil {
		w.output(key, action)
	}
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionState{ActionState: state}})
}

func (w *world) output(key string, action *fakeAction) {
	if len(action.output) == 0 {
		return
	}
	data, err := proto.Marshal(&commandv1.Output{Data: action.output})
	require.NoError(w.t, err)
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionOutput{ActionOutput: &pluginv1.ActionOutput{
		RepeatKey: key,
		Piece:     &pluginv1.OutputPiece{Data: data, NextOffset: uint64(len(action.output))},
	}}})
}

func (w *world) end(key string, end *corev1.End) {
	action := w.actions[key]
	if action == nil || action.end != nil {
		return
	}
	action.end = end
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionEnd{ActionEnd: &pluginv1.ActionEnd{RepeatKey: key, End: end}}})
}

// cancelAction ends a running command as one that a signal ended, with what it printed.
func (w *world) cancelAction(key string) {
	action := w.actions[key]
	if action == nil {
		return
	}
	end := done(w.t, &commandv1.StartEnd{How: &commandv1.StartEnd_Signal{Signal: 15}, Head: action.output, OutputBytes: uint64(len(action.output))})
	end.Outcome, end.Message = corev1.Outcome_OUTCOME_CANCELLED, "cancelled"
	w.end(key, end)
}

func done(t *testing.T, detail proto.Message) *corev1.End {
	data, err := proto.Marshal(detail)
	require.NoError(t, err)
	return &corev1.End{Outcome: corev1.Outcome_OUTCOME_DONE, Detail: data}
}

func (w *world) send(send *pluginv1.SendAction) {
	key := send.GetRepeatKey()
	w.sends = append(w.sends, key)
	if w.halted {
		w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionRefused{ActionRefused: &pluginv1.ActionRefused{RepeatKey: key, Refusal: pluginv1.Refusal_REFUSAL_HALTED}}})
		return
	}
	if w.settled[key] || w.actions[key] != nil {
		w.violations = append(w.violations, "sent the key "+key+" again")
		return
	}
	content := &corev1.ActionContent{}
	require.NoError(w.t, proto.Unmarshal(send.GetContent(), content))
	var name string
	var run func(action *fakeAction) *corev1.End
	switch content.GetType() {
	case "start":
		args := &commandv1.Start{}
		require.NoError(w.t, proto.Unmarshal(content.GetArguments(), args))
		name = args.GetScript()
		run = func(action *fakeAction) *corev1.End { return w.start(key, action) }
	case "read":
		args := &filesv1.Read{}
		require.NoError(w.t, proto.Unmarshal(content.GetArguments(), args))
		name = "read " + args.GetPath()
		run = func(*fakeAction) *corev1.End { return w.read(args) }
	case "write":
		args := &filesv1.Write{}
		require.NoError(w.t, proto.Unmarshal(content.GetArguments(), args))
		name = "write " + args.GetPath()
		run = func(*fakeAction) *corev1.End { return w.writeFile(args) }
	case "say":
		args := &textv1.Say{}
		require.NoError(w.t, proto.Unmarshal(content.GetArguments(), args))
		name = "say " + args.GetText()
		run = func(*fakeAction) *corev1.End {
			w.said = append(w.said, saying{key: key, text: args.GetText(), purpose: args.GetPurpose(), cause: args.GetCause(), answers: args.GetAnswers()})
			return &corev1.End{Outcome: corev1.Outcome_OUTCOME_DONE}
		}
	case "call":
		args := &toolsv1.Call{}
		require.NoError(w.t, proto.Unmarshal(content.GetArguments(), args))
		name = "call " + args.GetTool()
		run = func(*fakeAction) *corev1.End {
			w.ran = append(w.ran, "call "+args.GetTool()+" "+args.GetArguments())
			answer := "answer of " + args.GetTool()
			if w.large > 0 {
				answer = strings.Repeat("y", w.large)
			}
			return done(w.t, &toolsv1.CallEnd{Parts: []*toolsv1.Part{{What: &toolsv1.Part_Text{Text: answer}}}})
		}
	}
	if w.hangs[name] {
		run = func(*fakeAction) *corev1.End { return nil }
	}
	if w.loses[name] {
		w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionAccepted{ActionAccepted: &pluginv1.ActionAccepted{RepeatKey: key}}})
		return
	}
	action := &fakeAction{script: name}
	w.actions[key] = action
	end := run(action)
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionAccepted{ActionAccepted: &pluginv1.ActionAccepted{RepeatKey: key}}})
	if end != nil {
		w.end(key, end)
	}
	if hook := w.onSend[name]; hook != nil {
		delete(w.onSend, name)
		hook()
	}
}

// printed is the end of a command that printed n bytes: its first and last bytes, as much of them as
// an end holds.
func printed(n int) *commandv1.StartEnd {
	all := strings.Repeat("x ", n/2)
	end := &commandv1.StartEnd{Head: []byte(all[:min(len(all), 16<<10)]), OutputBytes: uint64(len(all)), OutputPath: "/out/1"}
	if len(all) > 16<<10 {
		end.Tail = []byte(all[len(all)-min(len(all), 24<<10):])
	}
	return end
}

// start runs a command. A script is "echo WORDS", "print BYTES", "fail", "uncertain",
// "sleep SECONDS" or "forever"; anything after a # is a comment.
func (w *world) start(key string, action *fakeAction) *corev1.End {
	script, _, _ := strings.Cut(action.script, " #")
	w.ran = append(w.ran, action.script)
	verb, rest, _ := strings.Cut(script, " ")
	switch verb {
	case "echo":
		return done(w.t, &commandv1.StartEnd{Head: []byte(rest + "\n"), OutputPath: "/out/1"})
	case "print":
		n, err := strconv.Atoi(rest)
		require.NoError(w.t, err)
		return done(w.t, printed(n))
	case "fail":
		return done(w.t, &commandv1.StartEnd{How: &commandv1.StartEnd_ExitStatus{ExitStatus: 1}})
	case "uncertain":
		return &corev1.End{Outcome: corev1.Outcome_OUTCOME_UNCERTAIN, Message: "the connection was lost"}
	case "sleep":
		seconds, err := strconv.Atoi(rest)
		require.NoError(w.t, err)
		action.output = []byte("working\n")
		w.timers = append(w.timers, timer{at: w.now + int64(time.Duration(seconds)*time.Second), fire: func() {
			// advance holds the lock.
			w.end(key, done(w.t, &commandv1.StartEnd{Head: []byte("slept\n")}))
		}})
		return nil
	}
	action.output = []byte("started\n")
	return nil
}

func fileFailed(t *testing.T, failure *filesv1.Failure) *corev1.End {
	data, err := proto.Marshal(failure)
	require.NoError(t, err)
	return &corev1.End{Outcome: corev1.Outcome_OUTCOME_FAILED, Reason: corev1.EndReason_END_REASON_KIND, Detail: data}
}

func digest(content string) []byte {
	sum := sha256.Sum256([]byte(content))
	return sum[:]
}

func (w *world) read(args *filesv1.Read) *corev1.End {
	if to := w.links[args.GetPath()]; to != "" {
		return fileFailed(w.t, &filesv1.Failure{Reason: filesv1.FailureReason_FAILURE_REASON_LINK, LeadsTo: to})
	}
	content, ok := w.files[args.GetPath()]
	if !ok {
		return fileFailed(w.t, &filesv1.Failure{Reason: filesv1.FailureReason_FAILURE_REASON_NOT_FOUND})
	}
	from := min(args.GetOffset(), uint64(len(content)))
	to := uint64(len(content))
	if args.GetMaxBytes() > 0 {
		to = min(to, from+args.GetMaxBytes())
	}
	return done(w.t, &filesv1.ReadEnd{Content: []byte(content[from:to]), Digest: digest(content), Size: uint64(len(content))})
}

func (w *world) writeFile(args *filesv1.Write) *corev1.End {
	if w.lost[args.GetPath()] {
		delete(w.lost, args.GetPath())
		return &corev1.End{Outcome: corev1.Outcome_OUTCOME_UNCERTAIN, Message: "the connection was lost"}
	}
	if to := w.links[args.GetPath()]; to != "" {
		return fileFailed(w.t, &filesv1.Failure{Reason: filesv1.FailureReason_FAILURE_REASON_LINK, LeadsTo: to})
	}
	if w.noWrite[args.GetPath()] {
		return fileFailed(w.t, &filesv1.Failure{Reason: filesv1.FailureReason_FAILURE_REASON_NO_RIGHT})
	}
	content, ok := w.files[args.GetPath()]
	matches := args.GetAbsent() && !ok || !args.GetAbsent() && ok && string(digest(content)) == string(args.GetDigest())
	if !matches {
		failure := &filesv1.Failure{Reason: filesv1.FailureReason_FAILURE_REASON_OTHER_CONTENT}
		if ok {
			failure.Digest = digest(content)
		}
		return fileFailed(w.t, failure)
	}
	w.files[args.GetPath()] = string(args.GetContent())
	return &corev1.End{Outcome: corev1.Outcome_OUTCOME_DONE}
}

func (w *world) input(input *pluginv1.Input) {
	w.lastInput++
	input.Number, input.AtNs = w.lastInput, w.now
	w.inputs = append(w.inputs, input)
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_Input{Input: input}})
}

// say, cancel, halt and resume are what a host does. The caller holds the lock.
func (w *world) say(text string) {
	w.input(&pluginv1.Input{What: &pluginv1.Input_Said{Said: &pluginv1.HostSaid{Source: "a person", Heard: &textv1.Heard{Text: text}}}})
}

func (w *world) cancel() {
	w.input(&pluginv1.Input{What: &pluginv1.Input_Cancel{Cancel: &pluginv1.HostCancel{}}})
}

func (w *world) halt() {
	w.halted = true
	w.pushMessage(brain.Message{Halt: true})
	for _, key := range slices.Sorted(maps.Keys(w.actions)) {
		w.cancelAction(key)
	}
	w.input(&pluginv1.Input{What: &pluginv1.Input_Halted{Halted: &pluginv1.BodyHalted{By: "an operator"}}})
}

func (w *world) resume() {
	w.halted = false
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_BodyState{BodyState: &pluginv1.BodyState{}}})
}

// connect is a new channel to a brain that has just started.
func (w *world) connect() *conn {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.conn = &conn{w: w, wake: make(chan struct{}, 1), dead: make(chan struct{})}
	w.part, w.timers = nil, slices.Clip(w.timers)
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_BrainStart{BrainStart: &pluginv1.BrainStart{KeyPrefix: keyPrefix, NextRecord: w.nextRecord}}})
	if w.snapshot != nil {
		w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateSnapshot{StateSnapshot: &pluginv1.StateSnapshot{Part: &pluginv1.StatePart{Data: w.snapshot, Last: true}}}})
	}
	for i, data := range w.records {
		number := w.nextRecord - uint64(len(w.records)-i)
		w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateRecord{StateRecord: &pluginv1.StateRecord{Number: number, Part: &pluginv1.StatePart{Data: data, Last: true}}}})
	}
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_BodyState{BodyState: &pluginv1.BodyState{Halted: w.halted}}})
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_DeviceList{DeviceList: &pluginv1.DeviceList{Devices: w.devices}}})
	for _, number := range slices.Sorted(maps.Keys(w.lists)) {
		w.toolList(number)
	}
	for _, input := range w.inputs {
		w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_Input{Input: input}})
	}
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_CaughtUp{CaughtUp: &pluginv1.CaughtUp{}}})
	return w.conn
}

func (w *world) toolList(number uint64) {
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StreamEvent{StreamEvent: &corev1.StreamEvent{DeviceNumber: number, Stream: "tools", Data: w.lists[number]}}})
}

// takeAway removes a device and tells the brain.
func (w *world) takeAway(number uint64) {
	w.devices = slices.DeleteFunc(slices.Clone(w.devices), func(d *corev1.Device) bool { return d.GetNumber() == number })
	w.push(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_DeviceList{DeviceList: &pluginv1.DeviceList{Devices: w.devices}}})
}

// do runs f with the lock held.
func (w *world) do(f func()) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.events++
	f()
}

func (w *world) quiet() (int, bool) {
	w.mu.Lock()
	defer w.mu.Unlock()
	return w.events, w.conn != nil && len(w.conn.queue) == 0 && w.busy <= w.silent
}

// run lets brains work in the world until until says yes while the brain waits. A brain that is
// killed is started again.
func (w *world) run(model brain.Provider, settings *pluginv1.BrainSettings, until func() bool) {
	w.t.Helper()
	ctx, stop := context.WithTimeout(w.t.Context(), 30*time.Second)
	defer stop()
	for {
		c := w.connect()
		service, err := brain.NewService(c, model, w, brain.Config{Settings: settings, Provider: "anthropic", RunID: "run", Jitter: func() float64 { return 0 }})
		require.NoError(w.t, err)
		brainCtx, cancel := context.WithCancel(ctx)
		exited := make(chan error, 1)
		go func() { exited <- service.Run(brainCtx) }()
		last, since := -1, time.Now()
		restart := false
		for !restart {
			select {
			case err := <-exited:
				cancel()
				require.ErrorIs(w.t, err, errKilled)
				restart = true
				continue
			case <-ctx.Done():
				cancel()
				require.Failf(w.t, "the run did not end", "said %v, ran %v", w.said, w.ran)
			case <-time.After(time.Millisecond):
			}
			select {
			case <-c.dead:
				// The kill came from outside a write.
				cancel()
				<-exited
				restart = true
				continue
			default:
			}
			events, idle := w.quiet()
			if events != last || !idle {
				last, since = events, time.Now()
				continue
			}
			if time.Since(since) < settle {
				continue
			}
			finished := false
			w.do(func() { finished = until() })
			if finished {
				cancel()
				<-exited
				require.Empty(w.t, w.violations)
				return
			}
			// What until did may be all there is to take in: with nothing new, the brain waits for
			// a time. With no time to wait for, it has not got there yet, or it never will and the
			// run does not end.
			w.advance()
			last = -1
		}
	}
}

func (w *world) texts() []string {
	var texts []string
	for _, s := range w.said {
		texts = append(texts, plain(s.text))
	}
	return texts
}

var handles = regexp.MustCompile(keyPrefix + `\d+(-\d+-\d+)?(-r\d+)?`)

func plain(text string) string { return handles.ReplaceAllString(text, "KEY") }

// model is a fake model. It gives the same request the same answer, however often it is asked, and
// each new request the next answer of its script.
type model struct {
	mu       sync.Mutex
	script   []reply
	seen     map[string]int
	requests []brain.Request
}

type reply func(request brain.Request) (brain.Answer, error)

func newModel(script ...reply) *model { return &model{script: script, seen: map[string]int{}} }

func (m *model) Answer(_ context.Context, request brain.Request, _ func()) (brain.Answer, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.requests = append(m.requests, request)
	encoded, err := json.Marshal(request)
	if err != nil {
		return brain.Answer{}, err
	}
	key := plain(string(encoded))
	i, ok := m.seen[key]
	if !ok {
		i = len(m.seen)
		m.seen[key] = i
	}
	if i >= len(m.script) {
		return text("the script is over")(request)
	}
	return m.script[i](request)
}

// distinct are the requests that were made, each once.
func (m *model) distinct() []string {
	m.mu.Lock()
	defer m.mu.Unlock()
	var requests []string
	for _, key := range slices.Sorted(maps.Keys(m.seen)) {
		// The start of a request is the same throughout; a failure shows what differs.
		_, turns, _ := strings.Cut(key, `"Turns":`)
		requests = append(requests, turns)
	}
	return slices.Sorted(slices.Values(requests))
}

// last is the newest request as JSON.
func (m *model) last(t *testing.T) string {
	m.mu.Lock()
	defer m.mu.Unlock()
	require.NotEmpty(t, m.requests)
	encoded, err := json.Marshal(m.requests[len(m.requests)-1])
	require.NoError(t, err)
	return string(encoded)
}

func text(words string) reply {
	return func(brain.Request) (brain.Answer, error) {
		raw, err := json.Marshal(map[string]string{"text": words})
		return brain.Answer{Raw: raw, Text: words}, err
	}
}

// use is a call of a tool with its arguments as JSON.
type use struct {
	name string
	args string
}

func run(script string) use { return use{"run", fmt.Sprintf(`{"command":%q}`, script)} }

func calls(uses ...use) reply {
	return func(request brain.Request) (brain.Answer, error) {
		answer := brain.Answer{}
		for i, u := range uses {
			answer.Calls = append(answer.Calls, brain.Call{ID: fmt.Sprintf("c%d_%d", len(request.Turns), i), Name: u.name, Input: json.RawMessage(u.args)})
		}
		raw, err := json.Marshal(answer.Calls)
		answer.Raw = raw
		return answer, err
	}
}

// cutOff and refused end an answer for another reason.
func cutOff(r reply) reply { return ends(r, brain.StopCutOff) }

func refused(r reply) reply { return ends(r, brain.StopRefused) }

func ends(r reply, stop brain.StopKind) reply {
	return func(request brain.Request) (brain.Answer, error) {
		answer, err := r(request)
		answer.Stop = stop
		return answer, err
	}
}

// handleCalls calls a tool with the handle that the newest result named.
func handleCalls(name string) reply {
	return func(request brain.Request) (brain.Answer, error) {
		encoded, err := json.Marshal(request.Turns)
		if err != nil {
			return brain.Answer{}, err
		}
		found := handles.FindAllString(string(encoded), -1)
		if len(found) == 0 {
			return brain.Answer{}, errors.New("no handle in the request")
		}
		return calls(use{name, fmt.Sprintf(`{"handle":%q}`, found[len(found)-1])})(request)
	}
}

func settings() *pluginv1.BrainSettings {
	return &pluginv1.BrainSettings{
		Instructions: "Help.",
		Models:       []*pluginv1.Model{{Provider: "anthropic", Name: "fake-model", WindowTokens: 200_000, MaxAnswerTokens: 8_000}},
		Limits:       &pluginv1.TaskLimits{},
	}
}

// saidTimes is an until: so many texts were said.
func (w *world) saidTimes(n int) func() bool {
	return func() bool { return len(w.said) >= n }
}

// requestsHold says that some request holds the words.
func requestsHold(m *model, words string) bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	return slices.ContainsFunc(slices.Collect(maps.Keys(m.seen)), func(r string) bool { return strings.Contains(r, words) })
}

// runOnce gives the error that ends a brain.
func runOnce(t *testing.T, w *world, m brain.Provider) error {
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	service, err := brain.NewService(w.connect(), m, w, brain.Config{Settings: settings(), Provider: "anthropic"})
	require.NoError(t, err)
	return service.Run(ctx)
}

// holds matches a record with the words in it.
func holds(words string) func([]byte, []uint64) bool {
	return func(record []byte, _ []uint64) bool { return strings.Contains(string(record), words) }
}

func endedZero() *commandv1.StartEnd { return &commandv1.StartEnd{OutputPath: "/out/1"} }

func newService(w *world, m brain.Provider, s *pluginv1.BrainSettings) error {
	_, err := brain.NewService(w.connect(), m, w, brain.Config{Settings: s, Provider: "anthropic"})
	return err
}
