package brain

import (
	"bytes"
	"context"
	"crypto/sha256"
	"fmt"
	"strings"
	"unicode/utf8"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	filesv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1alpha1"
	"google.golang.org/protobuf/proto"
)

// readTries bounds the steps in which a call sends an action again that is safe to repeat and ended
// uncertain.
const readTries = 3

type readInput struct {
	Path     string `json:"path"`
	Offset   uint64 `json:"offset,omitempty"`
	MaxBytes uint64 `json:"max_bytes,omitempty"`
	Device   string `json:"device,omitempty"`
}

type editInput struct {
	Path   string `json:"path"`
	Old    string `json:"old"`
	New    string `json:"new"`
	All    bool   `json:"all,omitempty"`
	Device string `json:"device,omitempty"`
}

type writeInput struct {
	Path    string `json:"path"`
	Content string `json:"content"`
	Device  string `json:"device,omitempty"`
}

// fileRead is what a read of a file came to. Exactly one of its parts is set.
type fileRead struct {
	end     *filesv1.ReadEnd
	absent  bool
	problem string
	// again says that there is no answer yet, or that the call is over with result.
	again  bool
	notRun bool
}

func readAction(key, device, path string, offset, maxBytes uint64) action {
	return action{key: key, device: device, typ: "read", args: &filesv1.Read{Path: path, Offset: offset, MaxBytes: maxBytes}}
}

// readFile reads under a key. It returns again when a stop or a halt came first, and uncertain when
// the read has to be sent as a next step.
func (s *service) readFile(ctx context.Context, a action, walled bool) (fileRead, bool, error) {
	got, err := s.finish(ctx, a, walled)
	switch {
	case err != nil:
		return fileRead{}, false, err
	case got.notSent:
		return fileRead{again: !walled, notRun: walled}, false, nil
	case got.end == nil:
		return fileRead{again: true}, false, nil
	case got.end.GetOutcome() == corev1.Outcome_OUTCOME_UNCERTAIN:
		return fileRead{problem: endText(got.end)}, true, nil
	case got.end.GetOutcome() == corev1.Outcome_OUTCOME_DONE:
		end := &filesv1.ReadEnd{}
		if err := proto.Unmarshal(got.end.GetDetail(), end); err != nil {
			return fileRead{problem: "the answer to the read cannot be decoded"}, false, nil
		}
		return fileRead{end: end}, false, nil
	}
	failure := fileFailure(got.end)
	if failure.GetReason() == filesv1.FailureReason_FAILURE_REASON_NOT_FOUND {
		return fileRead{absent: true, problem: "there is no such file"}, false, nil
	}
	return fileRead{problem: failureText(got.end, failure)}, false, nil
}

func fileFailure(end *corev1.End) *filesv1.Failure {
	failure := &filesv1.Failure{}
	if end.GetReason() != corev1.EndReason_END_REASON_KIND || proto.Unmarshal(end.GetDetail(), failure) != nil {
		return nil
	}
	return failure
}

func failureText(end *corev1.End, failure *filesv1.Failure) string {
	switch failure.GetReason() {
	case filesv1.FailureReason_FAILURE_REASON_LINK:
		return "the path passes a symbolic link, which leads to " + failure.GetLeadsTo()
	case filesv1.FailureReason_FAILURE_REASON_NOT_FOUND:
		return "there is no such file"
	case filesv1.FailureReason_FAILURE_REASON_WRONG_TYPE:
		return "it is not a file"
	case filesv1.FailureReason_FAILURE_REASON_NO_RIGHT:
		return "there is no right to do this"
	case filesv1.FailureReason_FAILURE_REASON_TOO_LARGE:
		return "the file is too large"
	case filesv1.FailureReason_FAILURE_REASON_NO_ROOM:
		return "there is no room"
	}
	return endText(end)
}

// nextStep writes down that the call goes on under a new key, and settles the old one.
func (s *service) nextStep(ctx context.Context, intent writeIntent, oldKey string) (callResult, error) {
	intent.Step++
	return callResult{again: true}, s.write(ctx, &record{Write: &intent}, nil, []string{oldKey})
}

// filesDevice names the files device of a call.
func (s *service) filesDevice(name string) (string, error) {
	device, err := s.device("files", name)
	if err != nil {
		return "", err
	}
	return device.GetName(), nil
}

func (s *service) doRead(ctx context.Context, i int) (callResult, error) {
	answer := s.state.Answer
	call := answer.Calls[i]
	input := readInput{}
	if err := arguments(call.Call.Input, &input); err != nil {
		return badCall("%v", err), nil
	}
	if input.Path == "" {
		return badCall("read needs a path"), nil
	}
	key := s.actionKey(answer.Record, i, call.Step)
	device, err := s.filesDevice(input.Device)
	if err != nil && !answer.Walled {
		// The read may have been sent before a restart, to a device that is away now.
		never, asked := s.neverSent(ctx, key)
		if asked != nil || never {
			return failed("%v", err), asked
		}
	}
	read, uncertain, err := s.readFile(ctx, s.readCall(key, device, input), answer.Walled)
	switch {
	case err != nil:
		return callResult{}, err
	case uncertain && call.Step < readTries && !answer.Walled:
		return s.nextStep(ctx, writeIntent{Call: i, Step: call.Step, Path: input.Path}, key)
	case read.again:
		return callResult{again: true}, nil
	case read.notRun:
		result := notRun(notRunStopped)
		result.settled = []string{key}
		return result, nil
	}
	var result callResult
	if read.end == nil {
		result = failed("%s: %s", input.Path, read.problem)
	} else {
		result = callResult{entry: resultEntry{Text: readText(input.Offset, read.end), Read: input.Path}}
	}
	result.settled = []string{key}
	return result, nil
}

func (s *service) readCall(key, device string, input readInput) action {
	limit := input.MaxBytes
	if limit == 0 || limit > readChars {
		limit = readChars
	}
	return readAction(key, device, input.Path, input.Offset, limit)
}

// beginRead sends the read of a call without waiting for it.
func (s *service) beginRead(ctx context.Context, i int) error {
	answer := s.state.Answer
	call := answer.Calls[i]
	input := readInput{}
	if call.Call.Name != toolRead || arguments(call.Call.Input, &input) != nil || input.Path == "" {
		return nil
	}
	device, err := s.filesDevice(input.Device)
	if err != nil {
		return nil
	}
	_, err = s.start(ctx, s.readCall(s.actionKey(answer.Record, i, call.Step), device, input), false)
	return err
}

func readText(offset uint64, end *filesv1.ReadEnd) string {
	content := end.GetContent()
	next := offset + uint64(len(content))
	// A part may end inside a character.
	for range utf8.UTFMax - 1 {
		if next >= end.GetSize() || utf8.Valid(content) || len(content) == 0 {
			break
		}
		content, next = content[:len(content)-1], next-1
	}
	if !utf8.Valid(content) {
		return fmt.Sprintf("the file is not text (%d bytes)", end.GetSize())
	}
	if offset == 0 && next >= end.GetSize() {
		return string(content)
	}
	text := fmt.Sprintf("%s\n[bytes %d to %d of %d", content, offset, next, end.GetSize())
	if next < end.GetSize() {
		text += fmt.Sprintf("; read on from offset %d", next)
	}
	return text + "]"
}

// change makes the new content of a file from what is there. A nil old content is a file that is not
// there. It returns a text for the model when the change cannot be made.
type change func(old []byte) (content []byte, problem string)

func editChange(input editInput) change {
	return func(old []byte) ([]byte, string) {
		if old == nil {
			return nil, "there is no such file"
		}
		return replace(string(old), input.Old, input.New, input.All)
	}
}

func writeChange(input writeInput) change {
	return func(old []byte) ([]byte, string) {
		return []byte(withEndings(string(old), input.Content)), ""
	}
}

// withEndings gives text the line endings of a file that uses CRLF.
func withEndings(file, text string) string {
	if !strings.Contains(file, "\r\n") {
		return text
	}
	return strings.ReplaceAll(strings.ReplaceAll(text, "\r\n", "\n"), "\n", "\r\n")
}

func replace(file, old, replacement string, all bool) ([]byte, string) {
	if old == "" {
		return nil, "the old text is empty"
	}
	if !strings.Contains(file, old) {
		old, replacement = withEndings(file, old), withEndings(file, replacement)
	}
	switch n := strings.Count(file, old); {
	case n == 0:
		return nil, "the old text is not in the file. The nearest lines are:\n" + nearest(file, old)
	case n > 1 && !all:
		lines := make([]string, 0, n)
		for at := 0; ; {
			i := strings.Index(file[at:], old)
			if i < 0 {
				break
			}
			lines = append(lines, fmt.Sprint(1+strings.Count(file[:at+i], "\n")))
			at += i + len(old)
		}
		return nil, fmt.Sprintf("the old text is in the file %d times, at lines %s. Name more of the text around the one you mean, or set all.", n, strings.Join(lines, ", "))
	}
	return []byte(strings.ReplaceAll(file, old, replacement)), ""
}

// nearest shows the lines of the file that share the most words with the first line of old.
func nearest(file, old string) string {
	lines := strings.Split(file, "\n")
	first, _, _ := strings.Cut(strings.TrimSpace(old), "\n")
	words := strings.Fields(first)
	best, score := 0, -1
	for i, line := range lines {
		n := 0
		for _, word := range words {
			if strings.Contains(line, word) {
				n += len(word)
			}
		}
		if n > score {
			best, score = i, n
		}
	}
	b := &strings.Builder{}
	for i := max(best-2, 0); i < min(best+3, len(lines)); i++ {
		fmt.Fprintf(b, "%d: %s\n", i+1, strings.TrimSuffix(lines[i], "\r"))
	}
	return firstRunes(b.String(), resultHeadChars)
}

func (s *service) doEdit(ctx context.Context, i int) (callResult, error) {
	input := editInput{}
	if err := arguments(s.state.Answer.Calls[i].Call.Input, &input); err != nil {
		return badCall("%v", err), nil
	}
	if input.Path == "" {
		return badCall("edit needs a path"), nil
	}
	return s.changeFile(ctx, i, input.Path, input.Device, editChange(input), true)
}

func (s *service) doWrite(ctx context.Context, i int) (callResult, error) {
	input := writeInput{}
	if err := arguments(s.state.Answer.Calls[i].Call.Input, &input); err != nil {
		return badCall("%v", err), nil
	}
	if input.Path == "" {
		return badCall("write needs a path"), nil
	}
	return s.changeFile(ctx, i, input.Path, input.Device, writeChange(input), false)
}

// changeFile is an edit or a write: it reads the file, writes both digests into the log and sends
// the write. A call that has its digests in the log is looked up in the file.
func (s *service) changeFile(ctx context.Context, i int, path, name string, to change, isEdit bool) (callResult, error) {
	answer := s.state.Answer
	call := answer.Calls[i]
	device, err := s.filesDevice(name)
	if err != nil && !answer.Walled {
		// The step under way may have been sent before a restart, to a device that is away now.
		never, asked := s.neverSent(ctx, s.actionKey(answer.Record, i, call.Step))
		switch {
		case asked != nil:
			return callResult{}, asked
		case never && call.Write != nil:
			return failed("%s: %v. It is not known whether an earlier try changed the file: read it before you change it.", path, err), nil
		case never:
			return failed("%v", err), nil
		}
	}
	if call.Write == nil || call.Write.To == nil {
		return s.readForChange(ctx, i, path, device, to, isEdit)
	}
	intent := *call.Write
	key := s.actionKey(answer.Record, i, intent.Step)
	content, have := s.contents[key]
	got, err := s.askKey(ctx, key)
	if err != nil {
		return callResult{}, err
	}
	// Without the content in hand, or behind a wall, a write that did not start is looked up.
	if got.notSent && (!have || answer.Walled) {
		return s.lookUp(ctx, i, intent, device, to, false)
	}
	a := action{key: key, device: device, typ: "write", args: writeArgs(intent, content)}
	got, err = s.finish(ctx, a, answer.Walled)
	switch {
	case err != nil:
		return callResult{}, err
	case got.notSent && answer.Walled:
		return s.lookUp(ctx, i, intent, device, to, false)
	case got.notSent || got.end == nil:
		return callResult{again: true}, nil
	case got.end.GetOutcome() == corev1.Outcome_OUTCOME_UNCERTAIN:
		return s.lookUp(ctx, i, intent, device, to, true)
	case got.end.GetOutcome() == corev1.Outcome_OUTCOME_DONE:
		return writtenResult(i, intent, key), nil
	}
	failure := fileFailure(got.end)
	if failure.GetReason() == filesv1.FailureReason_FAILURE_REASON_OTHER_CONTENT {
		// The write of another content: what is there now may still be the wanted one.
		return s.lookUp(ctx, i, intent, device, to, true)
	}
	result := failed("%s: %s", path, failureText(got.end, failure))
	result.settled = []string{key}
	return result, nil
}

func writeArgs(intent writeIntent, content []byte) *filesv1.Write {
	args := &filesv1.Write{Path: intent.Path, To: intent.To, Content: content, From: &filesv1.Write_Absent{Absent: true}}
	if len(intent.From) > 0 {
		args.From = &filesv1.Write_Digest{Digest: intent.From}
	}
	return args
}

// readForChange is the first step of a change: the read, and the record of the digests.
func (s *service) readForChange(ctx context.Context, i int, path, device string, to change, isEdit bool) (callResult, error) {
	answer := s.state.Answer
	step := answer.Calls[i].Step
	key := s.actionKey(answer.Record, i, step)
	read, uncertain, err := s.readFile(ctx, readAction(key, device, path, 0, 0), answer.Walled)
	switch {
	case err != nil:
		return callResult{}, err
	case answer.Walled:
		result := notRun(notRunStopped)
		result.settled = []string{key}
		return result, nil
	case uncertain && step < readTries:
		return s.nextStep(ctx, writeIntent{Call: i, Step: step, Path: path}, key)
	case read.again:
		return callResult{again: true}, nil
	}
	fail := func(format string, args ...any) (callResult, error) {
		result := failed("%s: %s", path, fmt.Sprintf(format, args...))
		if isEdit {
			result.entry.FailedEdit = path
			if s.state.Task != nil && s.state.Task.FailedEdits[path] >= failedEditLimit-1 {
				result.entry.Text += "\nThis file failed to be edited several times in a row. Read it again, or write it whole."
			}
		}
		result.settled = []string{key}
		return result, nil
	}
	var old []byte
	switch {
	case read.end != nil:
		if uint64(len(read.end.GetContent())) < read.end.GetSize() {
			return fail("the file is too large to change this way; use a command")
		}
		old = append([]byte{}, read.end.GetContent()...)
		if !isEdit && (s.state.Task == nil || !contains(s.state.Task.Read, path)) {
			return fail("the file is there and you have not read it. Read it first.")
		}
	case !read.absent:
		return fail("%s", read.problem)
	}
	content, problem := to(old)
	if problem != "" {
		return fail("%s", problem)
	}
	sum := sha256.Sum256(content)
	intent := writeIntent{Call: i, Step: step + 1, Path: path, To: sum[:]}
	if old != nil {
		intent.From = append([]byte{}, read.end.GetDigest()...)
	}
	intent.Diff = diff(path, old, content)
	s.contents[s.actionKey(answer.Record, i, intent.Step)] = content
	return callResult{again: true}, s.write(ctx, &record{Write: &intent}, nil, []string{key})
}

func contains(list []string, value string) bool {
	for _, have := range list {
		if have == value {
			return true
		}
	}
	return false
}

func writtenResult(i int, intent writeIntent, key string) callResult {
	return callResult{entry: resultEntry{Text: intent.Diff, Changed: intent.Path, Read: intent.Path}, settled: []string{key}}
}

// lookUp reads a file whose write is in the log, to learn what became of the write: the wanted
// content means done; the old one, that the write is sent again, unless a stop came; any other, that
// the model is told. ended says that the write's key has an end and is not used again.
func (s *service) lookUp(ctx context.Context, i int, intent writeIntent, device string, to change, ended bool) (callResult, error) {
	answer := s.state.Answer
	key := s.actionKey(answer.Record, i, intent.Step)
	if s.halted {
		if !answer.Walled {
			return callResult{again: true}, nil
		}
		// Behind a wall nothing is left to do before the look, which has to wait for the resume.
		return callResult{again: true}, s.await(ctx, func() bool { return !s.halted })
	}
	lookKey := fmt.Sprintf("%s-r%d", key, s.looks)
	s.looks++
	read, _, err := s.readFile(ctx, readAction(lookKey, device, intent.Path, 0, 0), false)
	if err != nil || read.again {
		return callResult{again: true}, err
	}
	settled := []string{key, lookKey}
	var digest, content []byte
	if read.end != nil {
		digest, content = read.end.GetDigest(), read.end.GetContent()
	}
	sum := func(data []byte) []byte { d := sha256.Sum256(data); return d[:] }
	switch {
	case read.end != nil && bytes.Equal(digest, intent.To):
		result := writtenResult(i, intent, key)
		result.settled = settled
		return result, nil
	case (read.end != nil && bytes.Equal(digest, intent.From)) || (read.absent && len(intent.From) == 0):
		if answer.Walled {
			result := notRun(notRunStopped)
			result.settled = settled
			return result, nil
		}
		var old []byte
		if read.end != nil {
			old = append([]byte{}, content...)
		}
		wanted, problem := to(old)
		if problem != "" || !bytes.Equal(sum(wanted), intent.To) {
			break
		}
		if ended {
			intent.Step++
			next := s.actionKey(answer.Record, i, intent.Step)
			s.contents[next] = wanted
			return callResult{again: true}, s.write(ctx, &record{Write: &intent}, nil, settled)
		}
		s.contents[key] = wanted
		return callResult{again: true}, nil
	}
	text := intent.Path + ": the file has changed meanwhile and may hold the change already. Look before you change it."
	if read.end != nil {
		text += "\nIt holds now:\n" + shorten(string(content), "")
	} else if read.problem != "" {
		text += "\n" + read.problem
	}
	result := callResult{entry: resultEntry{Text: text, IsError: true, Breaks: true, FailedEdit: intent.Path}, settled: settled}
	return result, nil
}

// diff shows the lines that differ, without the lines that stay at the start and at the end.
func diff(path string, old, changed []byte) string {
	before, after := strings.Split(string(old), "\n"), strings.Split(string(changed), "\n")
	if old == nil {
		return fmt.Sprintf("created %s (%d lines)", path, len(after))
	}
	start := 0
	for start < len(before) && start < len(after) && before[start] == after[start] {
		start++
	}
	end := 0
	for end < len(before)-start && end < len(after)-start && before[len(before)-1-end] == after[len(after)-1-end] {
		end++
	}
	b := &strings.Builder{}
	fmt.Fprintf(b, "changed %s at line %d\n", path, start+1)
	for _, line := range before[start : len(before)-end] {
		fmt.Fprintf(b, "-%s\n", strings.TrimSuffix(line, "\r"))
	}
	for _, line := range after[start : len(after)-end] {
		fmt.Fprintf(b, "+%s\n", strings.TrimSuffix(line, "\r"))
	}
	return shorten(b.String(), "")
}
