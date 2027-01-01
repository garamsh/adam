//go:build unix

package sandbox

import (
	"context"
	"errors"
	"fmt"
	"maps"
	"path"
	"slices"
	"strings"
	"sync"
	"time"

	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/durationpb"

	commandv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

const (
	// maxVariable is the most bytes of a name with its value, and maxEnvironment of all of them.
	maxVariable    = 131_070
	maxEnvironment = 512 << 10
	// killAfter is how long a command has after SIGTERM.
	killAfter = 10 * time.Second
	// haltWithin is how long a halt or a release waits for the launcher before it is answered. The
	// core allows 3 s.
	haltWithin = 2500 * time.Millisecond

	// stopCancel and stopHalt are what the launcher keeps as why a command was stopped.
	stopCancel = "cancel"
	stopHalt   = "halt"
	// stopRelease and stopSilently are for what has not begun: the first is told as not started.
	stopRelease  = "release"
	stopSilently = "silently"
)

// sending names one sending of one action.
type sending struct {
	key    string
	number uint32
}

func (n sending) box() *launcherv1alpha1.BoxName {
	return &launcherv1alpha1.BoxName{RepeatKey: n.key, Sending: n.number}
}

func nameOf(box *launcherv1alpha1.BoxName) sending {
	return sending{key: box.GetRepeatKey(), number: box.GetSending()}
}

// command is a sending of `start` whose end the core has not got yet. The service's lock guards what
// follows ctx.
type command struct {
	name sending
	// open is what the launcher is asked for, nil when this process did not get the action.
	open      *launcherv1alpha1.OpenBox
	expiresNs int64
	ctx       context.Context
	drop      context.CancelFunc

	// news gets something when one of the fields below changed.
	news  chan struct{}
	state *launcherv1alpha1.BoxState
	// stop is why it has to stop, empty while it need not.
	stop string
	// told says that the launcher took the signal for it.
	told bool
	// toldRunning says that the core knows that it runs.
	toldRunning bool
	// from is where the output is to be sent from, nil when it goes on where it is.
	from *uint64
}

func (c *command) notify() {
	select {
	case c.news <- struct{}{}:
	default:
	}
}

// track makes the entry of a sending. The caller holds the lock.
func (s *service) track(name sending) *command {
	c := &command{name: name, news: make(chan struct{}, 1)}
	c.ctx, c.drop = context.WithCancel(s.ctx)
	s.commands[name] = c
	return c
}

func (s *service) untrack(c *command) {
	c.drop()
	if s.commands[c.name] == c {
		delete(s.commands, c.name)
	}
}

// rank orders the states a box goes through.
func rank(state *launcherv1alpha1.BoxState) int {
	switch state.GetState().(type) {
	case *launcherv1alpha1.BoxState_Waiting:
		return 1
	case *launcherv1alpha1.BoxState_Running:
		return 2
	case *launcherv1alpha1.BoxState_Ended, *launcherv1alpha1.BoxState_NotStarted:
		return 3
	}
	return 0
}

// BoxChanged is called by the launcher's side with every state of a box that comes.
func (s *service) BoxChanged(state *launcherv1alpha1.BoxState) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if c := s.commands[nameOf(state.GetName())]; c != nil && rank(state) > rank(c.state) {
		c.state = state
		c.notify()
	}
}

func (s *service) start(action *receive.Action) {
	name := sending{key: action.RepeatKey, number: action.Sending}
	open, err := s.opening(name, action.Arguments)
	if err != nil {
		s.end(name, &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_INVALID, Message: err.Error()})
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.commands[name] != nil {
		// The same sending again: its end comes once.
		return
	}
	c := s.track(name)
	c.open, c.expiresNs = open, action.ExpiresNs
	before, given := s.opened, make(chan struct{})
	s.opened = given
	go func() {
		given := sync.OnceFunc(func() { close(given) })
		defer given()
		if s.give(c, before) {
			given()
			s.watch(c)
		}
	}()
}

// opening is what the launcher is asked for.
func (s *service) opening(name sending, arguments []byte) (*launcherv1alpha1.OpenBox, error) {
	start := &commandv1alpha1.Start{}
	if err := proto.Unmarshal(arguments, start); err != nil {
		return nil, err
	}
	if strings.ContainsRune(start.GetScript(), 0) || strings.ContainsRune(start.GetFolder(), 0) {
		return nil, errors.New("a script and a folder have no zero byte")
	}
	total := 0
	for name, value := range start.GetEnvironment() {
		if name == "" || strings.ContainsAny(name, "=\x00") || strings.ContainsRune(value, 0) {
			return nil, fmt.Errorf("%q is not a name and a value for an environment", name)
		}
		if len(name)+len(value) > maxVariable {
			return nil, fmt.Errorf("%q has more than %d bytes with its value", name, maxVariable)
		}
		total += len(name) + len(value)
	}
	if total > maxEnvironment {
		return nil, fmt.Errorf("the environment has %d bytes, and at most %d are taken", total, maxEnvironment)
	}
	folder := start.GetFolder()
	if !path.IsAbs(folder) {
		s.mu.Lock()
		folder = path.Join(s.told.GetFolder(), folder)
		s.mu.Unlock()
	}
	return &launcherv1alpha1.OpenBox{
		Name: name.box(), Command: []string{shell, "-c", start.GetScript()}, Folder: folder, Environment: start.GetEnvironment(),
		MaxOutputBytes: maxOutput,
	}, nil
}

// give gives a command to the launcher after the one that came before it. It returns false when the
// command needs nothing more.
func (s *service) give(c *command, before <-chan struct{}) bool {
	for waiting := true; waiting && !s.settled(c); {
		select {
		case <-before:
			waiting = false
		case <-c.news:
		case <-c.ctx.Done():
			return false
		}
	}
	for !s.settled(c) {
		answer, err := s.boxes.Ask(c.ctx, s.request(c))
		if errors.Is(err, ErrAway) {
			// Whether the name was taken is found out by asking again.
			err = s.boxes.Wait(c.ctx)
			if err == nil {
				continue
			}
		}
		if err != nil {
			s.giveUp(c, err)
			return false
		}
		if answer.GetBoxExists() != nil {
			s.mu.Lock()
			c.open = nil
			s.mu.Unlock()
			continue
		}
		if refused := answer.GetBoxNotOpened(); refused != nil {
			s.done(c, failedStart(commandv1alpha1.StartFailureReason_START_FAILURE_REASON_UNSPECIFIED, refused.GetReason()))
			return false
		}
		return true
	}
	return true
}

// giveUp ends what cannot go on, unless it was dropped.
func (s *service) giveUp(c *command, err error) {
	if c.ctx.Err() == nil {
		s.fail(err)
	}
}

// settled reports whether the launcher said more of a command than that it waits.
func (s *service) settled(c *command) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return rank(c.state) > 1
}

// request is what the launcher has to do for a command that it has not said anything of. Each takes
// the name of the box, so that one of them alone decides.
func (s *service) request(c *command) *launcherv1alpha1.SandboxToLauncher {
	s.mu.Lock()
	defer s.mu.Unlock()
	switch {
	case c.stop == stopCancel || c.stop == stopHalt:
		return stopping(c.name, c.stop)
	case c.stop != "" || c.open == nil:
		return looking(c.name)
	}
	open := proto.CloneOf(c.open)
	open.StartWithin = durationpb.New(s.left(c.expiresNs))
	return &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_OpenBox{OpenBox: open}}
}

func looking(name sending) *launcherv1alpha1.SandboxToLauncher {
	return &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_LookAtBox{LookAtBox: &launcherv1alpha1.LookAtBox{Name: name.box()}}}
}

func stopping(name sending, why string) *launcherv1alpha1.SandboxToLauncher {
	return &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_SignalBox{SignalBox: &launcherv1alpha1.SignalBox{
		Name: name.box(), Signal: int32(unix.SIGTERM), KillAfterMs: uint32(killAfter.Milliseconds()), Why: why,
	}}}
}

// known returns every box the launcher keeps.
func (s *service) known() (map[sending]*launcherv1alpha1.BoxState, error) {
	answer, err := s.boxes.Ask(s.ctx, &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_ListBoxes{ListBoxes: &launcherv1alpha1.ListBoxes{}}})
	if err != nil {
		return nil, err
	}
	known := map[sending]*launcherv1alpha1.BoxState{}
	for _, state := range answer.GetBoxListing().GetBoxes() {
		known[nameOf(state.GetName())] = state
	}
	return known, nil
}

// adopt follows a box that this process did not open, or whose end the core got before. It returns nil
// when somebody follows it already.
func (s *service) adopt(state *launcherv1alpha1.BoxState, from uint64) *command {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.commands[nameOf(state.GetName())] != nil {
		return nil
	}
	c := s.track(nameOf(state.GetName()))
	c.state, c.toldRunning, c.from = state, true, &from
	return c
}

// cancel stops one sending: a command by its box, an action on files only when it has not begun.
func (s *service) cancel(m *pluginv1alpha1.CancelSending) {
	name, why := sending{key: m.GetRepeatKey(), number: m.GetSending()}, stopCancel
	if m.GetHalt() {
		why = stopHalt
	}
	s.mu.Lock()
	c := s.commands[name]
	if c != nil && c.stop == "" {
		c.stop = why
	}
	for w := range s.waiting {
		if w.name == name && w.stop == "" {
			w.stop = why
		}
	}
	s.mu.Unlock()
	go func() {
		if c == nil {
			known, err := s.known()
			if err != nil || known[name] == nil {
				// The core asks again when the unit is back.
				return
			}
			if c = s.adopt(known[name], known[name].GetOutputBytes()); c != nil {
				go s.watch(c)
			}
		}
		s.signalAll(map[sending]struct{}{name: {}}, why)
	}()
}

// halt stops every command of the unit, also one that this process does not know. It answers when the
// launcher has taken each signal, or after haltWithin, with what has not ended by then.
func (s *service) halt(epoch uint64) {
	s.mu.Lock()
	names := map[sending]struct{}{}
	for name, c := range s.commands {
		if c.stop == "" {
			c.stop = stopHalt
		}
		if rank(c.state) < 3 {
			names[name] = struct{}{}
		}
	}
	s.stopWaiting(stopHalt)
	s.mu.Unlock()
	go s.within(func() {
		known, err := s.known()
		for name, state := range known {
			if rank(state) < 3 {
				names[name] = struct{}{}
			} else {
				delete(names, name)
			}
		}
		if err != nil {
			// Not for a unit that is out of reach: the core stops what runs there when it is back.
			return
		}
		s.signalAll(names, stopHalt)
	}, func() { s.haltDone(epoch, s.unended()...) })
}

// within calls answer when work is done, or after haltWithin. Work that is slower goes on.
func (s *service) within(work, answer func()) {
	done := make(chan struct{})
	go func() {
		defer close(done)
		work()
	}()
	late := time.NewTimer(haltWithin)
	defer late.Stop()
	select {
	case <-done:
	case <-late.C:
	case <-s.ctx.Done():
		return
	}
	answer()
}

// unended names what the core gave this process and has not ended, with why.
func (s *service) unended() []*corev1alpha1.UnconfirmedStop {
	s.mu.Lock()
	defer s.mu.Unlock()
	reasons := map[string]string{}
	for name := range s.doing {
		reasons[name.key] = "it had begun and has not ended"
	}
	for name, c := range s.commands {
		switch {
		case rank(c.state) == 3:
		case c.told:
			reasons[name.key] = "it was told to stop and has not ended"
		default:
			reasons[name.key] = "the launcher has not said that it was told to stop"
		}
	}
	unended := make([]*corev1alpha1.UnconfirmedStop, 0, len(reasons))
	for _, key := range slices.Sorted(maps.Keys(reasons)) {
		unended = append(unended, &corev1alpha1.UnconfirmedStop{RepeatKey: key, Reason: reasons[key]})
	}
	return unended
}

// release lets go what has not started. What runs goes on.
func (s *service) release(epoch uint64) {
	s.mu.Lock()
	names := map[sending]struct{}{}
	for name, c := range s.commands {
		if rank(c.state) < 2 {
			if c.stop == "" {
				c.stop = stopRelease
			}
			names[name] = struct{}{}
		}
	}
	s.stopWaiting(stopRelease)
	s.mu.Unlock()
	go s.within(func() { s.askAll(names, looking) }, func() { s.haltDone(epoch) })
}

// stopWaiting stops the actions on files that have not begun. The caller holds the lock.
func (s *service) stopWaiting(why string) {
	for w := range s.waiting {
		if w.stop == "" {
			w.stop = why
		}
	}
}

func (s *service) haltDone(epoch uint64, unconfirmed ...*corev1alpha1.UnconfirmedStop) {
	if err := s.core.HaltDone(epoch, unconfirmed...); err != nil {
		s.fail(err)
	}
}

// signalAll has the launcher stop each of names.
func (s *service) signalAll(names map[sending]struct{}, why string) {
	s.askAll(names, func(name sending) *launcherv1alpha1.SandboxToLauncher { return stopping(name, why) })
}

// askAll makes a request for each name at the same time and returns when all are answered or the
// launcher went away.
func (s *service) askAll(names map[sending]struct{}, request func(sending) *launcherv1alpha1.SandboxToLauncher) {
	var all sync.WaitGroup
	for name := range names {
		all.Go(func() {
			asked := request(name)
			if _, err := s.boxes.Ask(s.ctx, asked); err != nil {
				s.log.Info("a command was not reached", "key", name.key, "error", err)
				return
			}
			s.mu.Lock()
			defer s.mu.Unlock()
			if c := s.commands[name]; c != nil && asked.GetSignalBox() != nil {
				c.told = true
			}
		})
	}
	all.Wait()
}

// answer tells the core what became of a sending that was open when the unit was registered.
func (s *service) answer(open *pluginv1alpha1.OpenSending) {
	answer := &pluginv1alpha1.OpenAnswer{RepeatKey: open.GetRepeatKey(), Sending: open.GetSending()}
	if open.GetType() != "start" || open.GetDevice() != s.unit+".command" {
		answer.Answer = &pluginv1alpha1.OpenAnswer_Unknown{Unknown: &pluginv1alpha1.Unknown{}}
		s.sendAnswer(answer)
		return
	}
	name := sending{key: open.GetRepeatKey(), number: open.GetSending()}
	s.mu.Lock()
	if old := s.commands[name]; old != nil {
		s.untrack(old)
	}
	c := s.track(name)
	from := open.GetOutputFrom()
	c.toldRunning, c.from = true, &from
	s.mu.Unlock()
	if !s.give(c, s.nothing()) {
		return
	}
	s.mu.Lock()
	state := c.state
	if rank(state) == 3 {
		s.untrack(c)
	}
	s.mu.Unlock()
	if rank(state) == 2 {
		answer.Answer = &pluginv1alpha1.OpenAnswer_Running{Running: running(state)}
		s.sendAnswer(answer)
		s.watch(c)
		return
	}
	switch end := s.endOf(state); {
	case end == nil:
		answer.Answer = &pluginv1alpha1.OpenAnswer_NotStarted{NotStarted: &pluginv1alpha1.NotStarted{}}
	case end.GetOutcome() == corev1alpha1.Outcome_OUTCOME_UNCERTAIN:
		answer.Answer = &pluginv1alpha1.OpenAnswer_Unknown{Unknown: &pluginv1alpha1.Unknown{}}
	default:
		answer.Answer = &pluginv1alpha1.OpenAnswer_Ended{Ended: end}
	}
	s.sendAnswer(answer)
}

// nothing is a channel to wait for that is closed already.
func (s *service) nothing() <-chan struct{} {
	done := make(chan struct{})
	close(done)
	return done
}

func (s *service) sendAnswer(answer *pluginv1alpha1.OpenAnswer) {
	s.send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_OpenAnswer{OpenAnswer: answer}})
}

func (s *service) forget(m *pluginv1alpha1.ForgetActions) {
	s.mu.Lock()
	maps.DeleteFunc(s.doing, func(name sending, _ struct{}) bool { return slices.Contains(m.GetRepeatKeys(), name.key) })
	s.mu.Unlock()
	for _, key := range m.GetRepeatKeys() {
		answer, err := s.boxes.Ask(s.ctx, &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_ForgetBox{ForgetBox: &launcherv1alpha1.ForgetBox{RepeatKey: key}}})
		if err != nil || answer.GetBoxForgotten() == nil {
			// The core asks again when the unit is back.
			s.log.Info("an action was not forgotten", "key", key, "error", err)
			return
		}
	}
	s.send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsForgotten{ActionsForgotten: &pluginv1alpha1.ActionsForgotten{
		Unit: m.GetUnit(), RepeatKeys: m.GetRepeatKeys(),
	}}})
}

// erase has the launcher end and delete all commands of a conversation that was forgotten, and lets go of
// what is known of them here. Until then a halt names them.
func (s *service) erase(m *pluginv1alpha1.EraseActions) {
	s.mu.Lock()
	for name, c := range s.commands {
		if strings.HasPrefix(name.key, m.GetKeyPrefix()) {
			// Nobody waits for its output or its end.
			c.drop()
		}
	}
	for w := range s.waiting {
		if strings.HasPrefix(w.name.key, m.GetKeyPrefix()) {
			w.stop = stopSilently
		}
	}
	s.mu.Unlock()
	answer, err := s.boxes.Ask(s.ctx, &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_EraseBoxes{EraseBoxes: &launcherv1alpha1.EraseBoxes{KeyPrefix: m.GetKeyPrefix()}}})
	if err != nil || answer.GetBoxesErased() == nil {
		// The core asks again when the unit is back.
		s.log.Info("a conversation was not erased", "error", err)
		return
	}
	s.mu.Lock()
	for name, c := range s.commands {
		if strings.HasPrefix(name.key, m.GetKeyPrefix()) {
			s.untrack(c)
		}
	}
	s.mu.Unlock()
	if !s.filesDone(m.GetKeyPrefix()) {
		return
	}
	s.send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_ActionsErased{ActionsErased: &pluginv1alpha1.ActionsErased{
		Unit: m.GetUnit(), KeyPrefix: m.GetKeyPrefix(),
	}}})
}

// filesDone waits until no action on files whose key begins with this goes on. It returns false when the
// work of this connection ends first.
func (s *service) filesDone(keyPrefix string) bool {
	often := time.NewTicker(10 * time.Millisecond)
	defer often.Stop()
	for {
		s.mu.Lock()
		done := true
		for name := range s.doing {
			done = done && !strings.HasPrefix(name.key, keyPrefix)
		}
		for w := range s.waiting {
			done = done && !strings.HasPrefix(w.name.key, keyPrefix)
		}
		s.mu.Unlock()
		if done {
			return true
		}
		select {
		case <-often.C:
		case <-s.ctx.Done():
			return false
		}
	}
}

// begin notes an action other than a command that nothing can stop from here on. The caller holds the
// lock, and calls what is returned when the action is done.
func (s *service) begin(name sending) func() {
	s.doing[name] = struct{}{}
	return func() {
		s.mu.Lock()
		defer s.mu.Unlock()
		delete(s.doing, name)
	}
}

// signal does the action `signal`.
func (s *service) signal(action *receive.Action) {
	name := sending{key: action.RepeatKey, number: action.Sending}
	m := &commandv1alpha1.Signal{}
	if err := proto.Unmarshal(action.Arguments, m); err != nil {
		s.end(name, &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_INVALID, Message: err.Error()})
		return
	}
	s.mu.Lock()
	ended := s.begin(name)
	s.mu.Unlock()
	end := s.sendSignal(m)
	ended()
	s.end(name, end)
}

func (s *service) sendSignal(m *commandv1alpha1.Signal) *corev1alpha1.End {
	number := unix.SignalNum("SIG" + m.GetSignal())
	if number == 0 {
		return failedSignal(commandv1alpha1.SignalFailureReason_SIGNAL_FAILURE_REASON_UNKNOWN_SIGNAL, fmt.Sprintf("there is no signal %q", m.GetSignal()))
	}
	known, err := s.known()
	if err != nil {
		return failedSignal(commandv1alpha1.SignalFailureReason_SIGNAL_FAILURE_REASON_UNSPECIFIED, err.Error())
	}
	var to sending
	for name, state := range known {
		if name.key == m.GetStartKey() && rank(state) == 2 && name.number > to.number {
			to = name
		}
	}
	notRunning := failedSignal(commandv1alpha1.SignalFailureReason_SIGNAL_FAILURE_REASON_NOT_RUNNING, fmt.Sprintf("no command runs under %s", m.GetStartKey()))
	if to.number == 0 {
		return notRunning
	}
	answer, err := s.boxes.Ask(s.ctx, &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_SignalBox{SignalBox: &launcherv1alpha1.SignalBox{Name: to.box(), Signal: int32(number)}}})
	state := answer.GetBoxState()
	switch {
	case err != nil || state == nil:
		return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_UNCERTAIN, Reason: corev1alpha1.EndReason_END_REASON_UNKNOWN, Message: "the launcher did not say whether the signal was sent"}
	case rank(state) == 2, state.GetEnded().GetSignal() == int32(number):
		return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_DONE}
	}
	return notRunning
}
