//go:build unix

package sandbox

import (
	"errors"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/sandbox/files"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	filesv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

// change is an action on files that has not begun. The service's lock guards stop.
type change struct {
	name sending
	stop string
}

// file does an action on files after every change that came before it. A change does not wait for the
// reads before it: each of them sees one whole state of a file.
func (s *service) file(action *receive.Action) {
	name := sending{key: action.RepeatKey, number: action.Sending}
	w := &change{name: name}
	s.mu.Lock()
	before, done := s.changed, func() {}
	if action.Type == "write" || action.Type == "remove" {
		changed := make(chan struct{})
		s.changed, done = changed, func() { close(changed) }
	}
	s.waiting[w] = struct{}{}
	work := s.files
	s.mu.Unlock()
	go func() {
		defer done()
		select {
		case <-before:
		case <-s.ctx.Done():
			return
		}
		s.mu.Lock()
		delete(s.waiting, w)
		stop := w.stop
		ended := func() {}
		if stop == "" {
			ended = s.begin(name)
		}
		s.mu.Unlock()
		switch stop {
		case stopRelease:
			s.notStarted(name)
		case stopSilently:
		case stopCancel, stopHalt:
			s.end(name, &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_CANCELLED, Reason: stopReason(stop), Message: "it was stopped before it began"})
		default:
			end := &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_EXPIRED, Message: "its time was over before it began"}
			if s.left(action.ExpiresNs) > 0 {
				end = endOfFile(work, action)
			}
			ended()
			s.end(name, end)
		}
	}()
}

func endOfFile(work *files.Files, action *receive.Action) *corev1alpha1.End {
	detail, err := doFile(work, action)
	var failure *files.Failure
	switch {
	case err == nil:
		return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_DONE, Detail: encode(detail)}
	case errors.As(err, &failure):
		return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_KIND, Message: readable(failure.Message), Detail: encode(failure.Detail)}
	}
	return &corev1alpha1.End{Outcome: corev1alpha1.Outcome_OUTCOME_FAILED, Reason: corev1alpha1.EndReason_END_REASON_INVALID, Message: readable(err.Error())}
}

func doFile(work *files.Files, action *receive.Action) (proto.Message, error) {
	switch action.Type {
	case "read":
		return with(action, work.Read)
	case "write":
		return with(action, func(m *filesv1alpha1.Write) (*filesv1alpha1.WriteEnd, error) { return work.Write(action.RepeatKey, m) })
	case "remove":
		return with(action, work.Remove)
	case "list":
		return with(action, work.List)
	case "search":
		return with(action, work.Search)
	}
	return nil, files.InvalidError("the kind has no action " + action.Type)
}

// with decodes the arguments of an action for what does it.
func with[A any, P interface {
	*A
	proto.Message
}, E proto.Message](action *receive.Action, do func(P) (E, error)) (proto.Message, error) {
	arguments := P(new(A))
	if err := proto.Unmarshal(action.Arguments, arguments); err != nil {
		return nil, files.InvalidError(err.Error())
	}
	return do(arguments)
}
