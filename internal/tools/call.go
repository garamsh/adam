package tools

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"unicode/utf8"

	"google.golang.org/protobuf/proto"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	toolsv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

func (s *service) Call(ctx context.Context, call *toolsv1alpha1.Call) *corev1alpha1.End {
	if !isObject(call.GetArguments()) {
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS, "the arguments are not a JSON object", "")
	}
	ctx, cancel := context.WithTimeout(ctx, s.options.CallTimeout)
	defer cancel()
	// A call that was broken off before it started is not sent.
	if ctx.Err() != nil {
		return s.broken(ctx, ErrNotSent)
	}
	session, known := s.held(call.GetTool())
	if session == nil {
		return s.broken(ctx, ErrNotSent)
	}
	if !known {
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_NO_TOOL, "the server has no such tool", "")
	}

	answer, err := session.Call(ctx, call.GetTool(), []byte(call.GetArguments()))
	if err != nil {
		return s.broken(ctx, err)
	}
	trim(answer)
	return end(corev1alpha1.Outcome_OUTCOME_DONE, corev1alpha1.EndReason_END_REASON_UNSPECIFIED, "", answer)
}

// broken returns the end of a call that has no answer.
func (s *service) broken(ctx context.Context, err error) *corev1alpha1.End {
	// What the server answered goes to the caller, which may call again with better arguments.
	answered := ""
	var said *SaidError
	if errors.As(err, &said) {
		answered = ": " + cut(said.Said, maxSaid)
	}
	var asked *AskedError
	switch {
	case errors.As(err, &asked):
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ASKED,
			"the server asked for more input, which cannot be given", cut(asked.Asked, maxAnswer))
	case errors.Is(err, ErrNoTool):
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_NO_TOOL, "the server has no such tool", "")
	case errors.Is(err, ErrArguments):
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_ARGUMENTS, "the server refused the arguments"+answered, "")
	case errors.Is(err, ErrNoRight):
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_NO_RIGHT, "the server refused the caller"+answered, "")
	case errors.Is(err, ErrRefused):
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_UNSPECIFIED, "the server refused the request"+answered, "")
	}

	notSent := errors.Is(err, ErrNotSent)
	cause := context.Cause(ctx)
	switch {
	case errors.Is(cause, ErrHalted) || errors.Is(cause, ErrCancelled):
		reason := corev1alpha1.EndReason_END_REASON_CANCEL
		if errors.Is(cause, ErrHalted) {
			reason = corev1alpha1.EndReason_END_REASON_HALT
		}
		if notSent {
			return end(corev1alpha1.Outcome_OUTCOME_CANCELLED, reason, "the call was stopped before it was sent", nil)
		}
		return end(corev1alpha1.Outcome_OUTCOME_UNCERTAIN, reason, "the call was stopped after it was sent", nil)
	case notSent:
		s.logger.WarnContext(ctx, "a call was not sent", "error", err)
		return failed(toolsv1alpha1.CallFailureReason_CALL_FAILURE_REASON_UNSPECIFIED, "the server is not reached", "")
	case errors.Is(cause, context.DeadlineExceeded):
		return end(corev1alpha1.Outcome_OUTCOME_UNCERTAIN, corev1alpha1.EndReason_END_REASON_TIMEOUT, "the server gave no answer in time", nil)
	default:
		s.logger.WarnContext(ctx, "a call was broken off", "error", err)
		return end(corev1alpha1.Outcome_OUTCOME_UNCERTAIN, corev1alpha1.EndReason_END_REASON_UNKNOWN, "the call was broken off"+answered, nil)
	}
}

func end(outcome corev1alpha1.Outcome, reason corev1alpha1.EndReason, message string, detail proto.Message) *corev1alpha1.End {
	e := &corev1alpha1.End{Outcome: outcome, Reason: reason, Message: message}
	if detail != nil {
		// The messages of this kind hold only valid UTF-8, which is all Marshal can refuse.
		e.Detail, _ = proto.Marshal(detail)
	}
	return e
}

func failed(reason toolsv1alpha1.CallFailureReason, message, asked string) *corev1alpha1.End {
	return end(corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_KIND, message,
		&toolsv1alpha1.CallFailure{Reason: reason, Asked: asked})
}

func isObject(arguments string) bool {
	return strings.HasPrefix(strings.TrimLeft(arguments, " \t\r\n"), "{") && json.Valid([]byte(arguments))
}

// trim leaves out what an answer has no room for: the end of a text, a whole data or link part, and
// the structured value unless all of it fits. A part takes the room of its encoding, which counts
// where there are many small ones.
func trim(answer *toolsv1alpha1.CallEnd) {
	room := maxAnswer
	parts := answer.GetParts()
	answer.Parts = nil
	for _, part := range parts {
		size := proto.Size(&toolsv1alpha1.CallEnd{Parts: []*toolsv1alpha1.Part{part}})
		if text, ok := part.GetWhat().(*toolsv1alpha1.Part_Text); ok {
			// What the encoding adds to a shorter text is no more than to the whole.
			kept := cut(text.Text, max(room-(size-len(text.Text)), 0))
			answer.DroppedBytes += uint64(len(text.Text) - len(kept))
			if kept == "" {
				continue
			}
			text.Text = kept
			answer.Parts = append(answer.Parts, part)
			room -= proto.Size(&toolsv1alpha1.CallEnd{Parts: []*toolsv1alpha1.Part{part}})
			continue
		}
		if size > room {
			answer.DroppedBytes += uint64(len(part.GetLink()) + len(part.GetData().GetBytes()) + len(part.GetData().GetMediaType()))
			// What follows is not put in front of what was left out.
			room = 0
			continue
		}
		answer.Parts = append(answer.Parts, part)
		room -= size
	}
	if proto.Size(&toolsv1alpha1.CallEnd{Structured: answer.GetStructured()}) > room {
		answer.DroppedBytes += uint64(len(answer.GetStructured()))
		answer.Structured = ""
	}
}

// maxSaid is the most bytes of a server's error message that go into the end of a call.
const maxSaid = 1 << 10

// cut returns the start of text, at most size bytes and whole characters.
func cut(text string, size int) string {
	if len(text) <= size {
		return text
	}
	for size > 0 && !utf8.RuneStart(text[size]) {
		size--
	}
	return text[:size]
}
