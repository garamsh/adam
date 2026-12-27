//go:build unix

package sandbox

import (
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
	"time"

	"google.golang.org/protobuf/proto"

	commandv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/command/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

const (
	maxPiece = 64 << 10
	maxHead  = 16 << 10
	maxTail  = 24 << 10

	// A command that writes is looked at after shortLook, one that is silent less and less often.
	shortLook = 10 * time.Millisecond
	longLook  = 250 * time.Millisecond
)

// encode is for messages that this package made, which always can be encoded.
func encode(m proto.Message) []byte {
	b, err := proto.Marshal(m)
	if err != nil {
		panic(fmt.Sprintf("encode %T: %v", m, err))
	}
	return b
}

func running(state *launcherv1alpha1.BoxState) *pluginv1alpha1.Running {
	return &pluginv1alpha1.Running{Detail: encode(&commandv1alpha1.StartRunning{OutputPath: state.GetOutputPath()})}
}

// watch tells the core all that happens to a command until its end.
func (s *service) watch(c *command) {
	for !s.settled(c) {
		select {
		case <-c.news:
		case <-c.ctx.Done():
			return
		}
	}
	s.mu.Lock()
	state, tell := c.state, !c.toldRunning
	c.toldRunning = true
	s.mu.Unlock()
	if state.GetNotStarted() != nil {
		s.done(c, s.endOf(state))
		return
	}
	if tell {
		s.report(c.name, &pluginv1alpha1.ActionReport{Report: &pluginv1alpha1.ActionReport_Running{Running: running(state)}})
	}
	file, err := os.Open(state.GetOutputPath())
	if err != nil {
		s.log.Error("the output of a command is not there", "key", c.name.key, "error", err)
	} else {
		defer file.Close()
	}
	s.stream(c, file)
}

// stream sends the output of a command as it grows, and the end after it.
func (s *service) stream(c *command, file *os.File) {
	var at uint64
	buffer, look := make([]byte, maxPiece), shortLook
	for {
		s.mu.Lock()
		state := c.state
		if c.from != nil {
			at, c.from = *c.from, nil
		}
		s.mu.Unlock()
		// The state is from before the read, so what is read after an end is all there is.
		if n := s.piece(c.name, file, at, buffer); n > 0 {
			at, look = at+uint64(n), shortLook
			if c.ctx.Err() != nil {
				return
			}
			continue
		}
		if rank(state) == 3 && s.finish(c, state) {
			return
		}
		timer := time.NewTimer(look)
		select {
		case <-timer.C:
			look = min(2*look, longLook)
		case <-c.news:
		case <-c.ctx.Done():
			timer.Stop()
			return
		}
		timer.Stop()
	}
}

// finish tells the end, unless the output was asked for again meanwhile.
func (s *service) finish(c *command, state *launcherv1alpha1.BoxState) bool {
	end := s.endOf(state)
	s.mu.Lock()
	if c.from != nil {
		s.mu.Unlock()
		return false
	}
	dropped := c.ctx.Err() != nil
	s.untrack(c)
	s.mu.Unlock()
	if !dropped {
		s.end(c.name, end)
	}
	return true
}

// done tells the end of a command that did not start. A nil end is one that may be sent again.
func (s *service) done(c *command, end *corev1alpha1.End) {
	s.mu.Lock()
	dropped := c.ctx.Err() != nil
	s.untrack(c)
	s.mu.Unlock()
	switch {
	case dropped:
	case end == nil:
		s.notStarted(c.name)
	default:
		s.end(c.name, end)
	}
}

// piece sends what is in a file from an offset on, and returns how much that was.
func (s *service) piece(name sending, file *os.File, at uint64, buffer []byte) int {
	if file == nil {
		return 0
	}
	n, err := file.ReadAt(buffer, int64(at))
	if err != nil && !errors.Is(err, io.EOF) {
		s.log.Error("the output of a command cannot be read", "key", name.key, "error", err)
	}
	if n > 0 {
		s.report(name, &pluginv1alpha1.ActionReport{Report: &pluginv1alpha1.ActionReport_Output{Output: &pluginv1alpha1.OutputPiece{
			Stream: "output", Offset: at, Data: encode(&commandv1alpha1.Output{Data: buffer[:n]}), NextOffset: at + uint64(n),
		}}})
	}
	return n
}

// follow sends the output of a sending again.
func (s *service) follow(m *pluginv1alpha1.FollowOutput) {
	name, from := sending{key: m.GetRepeatKey(), number: m.GetSending()}, m.GetFromOffset()
	again := func() bool {
		s.mu.Lock()
		defer s.mu.Unlock()
		c := s.commands[name]
		if c != nil {
			c.from = &from
			c.notify()
		}
		return c != nil
	}
	if again() {
		return
	}
	known, err := s.known()
	state := known[name]
	if err != nil || state == nil || rank(state) == 1 || state.GetNotStarted() != nil {
		return
	}
	if rank(state) == 2 {
		if c := s.adopt(state, from); c != nil {
			s.watch(c)
		} else {
			again()
		}
		return
	}
	file, err := os.Open(state.GetOutputPath())
	if err != nil {
		s.log.Error("the output of a command is not there", "key", name.key, "error", err)
		return
	}
	defer file.Close()
	buffer := make([]byte, maxPiece)
	for s.ctx.Err() == nil {
		n := s.piece(name, file, from, buffer)
		if n == 0 {
			return
		}
		from += uint64(n)
	}
}

// endOf is how a command ended or why it did not start. Nil: it did not start and may be sent again.
func (s *service) endOf(state *launcherv1alpha1.BoxState) *corev1alpha1.End {
	if not := state.GetNotStarted(); not != nil {
		switch not.GetCause() {
		case launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_ASKED:
			return nil
		case launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_CANCELLED:
			return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_CANCELLED, Reason: stopReason(state.GetWhy()), Message: not.GetReason()}
		case launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_EXPIRED:
			return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_EXPIRED, Message: not.GetReason()}
		case launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_FOLDER:
			return failedStart(commandv1alpha1.StartFailureReason_START_FAILURE_REASON_FOLDER, not.GetReason())
		case launcherv1alpha1.NotStartedCause_NOT_STARTED_CAUSE_NO_ROOM:
			return failedStart(commandv1alpha1.StartFailureReason_START_FAILURE_REASON_NO_ROOM, not.GetReason())
		}
		return failedStart(commandv1alpha1.StartFailureReason_START_FAILURE_REASON_UNSPECIFIED, not.GetReason())
	}
	detail := &commandv1alpha1.StartEnd{OutputPath: state.GetOutputPath(), OutputBytes: state.GetOutputBytes(), DroppedBytes: state.GetDroppedBytes()}
	switch how := state.GetEnded().GetHow().(type) {
	case *corev1alpha1.ProcessEnd_ExitStatus:
		detail.How = &commandv1alpha1.StartEnd_ExitStatus{ExitStatus: how.ExitStatus}
	case *corev1alpha1.ProcessEnd_Signal:
		detail.How = &commandv1alpha1.StartEnd_Signal{Signal: how.Signal}
	default:
		return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_UNCERTAIN, Reason: corev1alpha1.EndReason_END_REASON_UNKNOWN, Message: "the command started, and nobody saw how it ended"}
	}
	if err := ends(detail); err != nil {
		s.log.Error("the output of a command cannot be read", "error", err)
	}
	end := &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_DONE, Detail: encode(detail)}
	if state.GetWhy() != "" {
		end.Outcome, end.Reason, end.Message = corev1alpha1.Outcome_OUTCOME_CANCELLED, stopReason(state.GetWhy()), "the command was stopped"
	}
	return end
}

// ends reads the first and the last bytes of the output.
func ends(detail *commandv1alpha1.StartEnd) error {
	file, err := os.Open(detail.GetOutputPath())
	if err != nil {
		return err
	}
	defer file.Close()
	size := int64(detail.GetOutputBytes())
	detail.Head = make([]byte, min(size, maxHead))
	detail.Tail = make([]byte, min(size, maxTail))
	_, headErr := io.ReadFull(io.NewSectionReader(file, 0, size), detail.Head)
	_, tailErr := io.ReadFull(io.NewSectionReader(file, size-int64(len(detail.Tail)), size), detail.Tail)
	if size == 0 {
		return nil
	}
	return errors.Join(headErr, tailErr)
}

func stopReason(why string) corev1alpha1.EndReason {
	if why == stopHalt {
		return corev1alpha1.EndReason_END_REASON_HALT
	}
	return corev1alpha1.EndReason_END_REASON_CANCEL
}

func failedStart(reason commandv1alpha1.StartFailureReason, message string) *corev1alpha1.End {
	return &corev1alpha1.End{
		Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_KIND, Message: message,
		Detail: encode(&commandv1alpha1.StartFailure{Reason: reason}),
	}
}

func failedSignal(reason commandv1alpha1.SignalFailureReason, message string) *corev1alpha1.End {
	return &corev1alpha1.End{
		Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_KIND, Message: message,
		Detail: encode(&commandv1alpha1.SignalFailure{Reason: reason}),
	}
}

// readable is a sentence as a message can hold it.
func readable(sentence string) string { return strings.ToValidUTF8(sentence, "\uFFFD") }
