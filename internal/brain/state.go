package brain

import (
	"bytes"
	"slices"
	"strings"
)

// state is what the log says: a snapshot, and the records after it applied in their order. All that
// the next request is built from is in it, and nothing but apply changes it.
type state struct {
	// Prefix is the start of every request of the present task. It does not change during it.
	Prefix *prefix `json:"prefix,omitempty"`
	// Turns is the conversation, since the last summary.
	Turns []Turn `json:"turns,omitempty"`
	// Waiting holds what arrived while calls of the newest answer had no result. It follows them.
	Waiting []Block `json:"waiting,omitempty"`
	// Answer is the newest answer that asked for calls.
	Answer *answerState `json:"answer,omitempty"`
	// Unseen says that the log holds something that the model has not seen and should.
	Unseen bool `json:"unseen,omitempty"`
	// Stopped says that a stop came and nothing to work on since.
	Stopped bool `json:"stopped,omitempty"`
	// Stuck is why the brain gave up its last task and needs a person. The next task ends it.
	Stuck string `json:"stuck,omitempty"`
	// Task is the present task. Nil when there is none.
	Task *taskState `json:"task,omitempty"`
	// Texts are due and have no end.
	Texts []textState `json:"texts,omitempty"`
	// ReportDue is the reason of a stop that has no report yet, ReportCause its cause, and Reported the
	// task it stopped.
	ReportDue   string     `json:"report_due,omitempty"`
	ReportCause Cause      `json:"report_cause,omitempty"`
	Reported    *taskState `json:"reported,omitempty"`
	// Running are the commands that the model was told are still running, by their keys.
	Running map[string]runningCommand `json:"running,omitempty"`
	// Unanswered are the numbers of the person's inputs that no text has answered.
	Unanswered []uint64 `json:"unanswered,omitempty"`
	// Use is what the newest answer used, whose count of the request tells the size of the next one.
	Use *useState `json:"use,omitempty"`
	// Billed is what the newest call of the model used, whatever came of it.
	Billed *useState `json:"billed,omitempty"`
	// Wall is the number of the newest record of a stop.
	Wall uint64 `json:"wall,omitempty"`
	// Starts counts the starts of the brain since a record other than such a start.
	Starts int `json:"starts,omitempty"`
}

// prefix is what a task is started with.
type prefix struct {
	System string    `json:"system"`
	Tools  []ToolDef `json:"tools,omitempty"`
}

func (p *prefix) equal(other prefix) bool {
	return p.System == other.System && slices.EqualFunc(p.Tools, other.Tools, func(a, b ToolDef) bool {
		return a.Name == b.Name && a.Description == b.Description && bytes.Equal(a.Schema, b.Schema)
	})
}

type taskState struct {
	StartNs   int64  `json:"start_ns"`
	Steps     uint32 `json:"steps,omitempty"`
	CostMicro uint64 `json:"cost_micro,omitempty"`
	// Said are the words of persons in this task, the task itself first.
	Said []string `json:"said,omitempty"`
	// Read and Changed are the files read and changed in this task.
	Read      []string `json:"read,omitempty"`
	Changed   []string `json:"changed,omitempty"`
	Uncertain []string `json:"uncertain,omitempty"`
	// FailedEdits counts the failed edits of a file in a row.
	FailedEdits map[string]int `json:"failed_edits,omitempty"`
	CutOffs     int            `json:"cut_offs,omitempty"`
	BadCalls    int            `json:"bad_calls,omitempty"`
	// Last and Same find the same call with the same result again and again.
	Last string `json:"last,omitempty"`
	Same int    `json:"same,omitempty"`
	// Empties counts the answers in a row that said nothing and called nothing.
	Empties int `json:"empties,omitempty"`
	// SmallSummaries counts the summaries in a row that gained less than a tenth.
	SmallSummaries int `json:"small_summaries,omitempty"`
	// Warned says that the model was told that it repeats itself.
	Warned bool `json:"warned,omitempty"`
}

type answerState struct {
	// Record is the number of the answer's record. The keys of its actions are made from it.
	Record uint64      `json:"record"`
	AtNs   int64       `json:"at_ns"`
	Calls  []callState `json:"calls"`
	// Walled says that a stop came after the answer, so that none of its calls is sent.
	Walled bool `json:"walled,omitempty"`
	// Broken says that a call did not end done, so that the calls after it are not run.
	Broken bool `json:"broken,omitempty"`
}

type callState struct {
	Call    Call   `json:"call"`
	Done    bool   `json:"done,omitempty"`
	Result  string `json:"result,omitempty"`
	IsError bool   `json:"is_error,omitempty"`
	// Step is the step inside the call that is next or under way.
	Step int `json:"step,omitempty"`
	// Write is what the brain is about to do to a file.
	Write *writeIntent `json:"write,omitempty"`
	// Waits says that the call has begun to wait for a command.
	Waits bool `json:"waits,omitempty"`
}

// writeIntent is a write to a file that is in the log before it is sent.
type writeIntent struct {
	Call int    `json:"call"`
	Step int    `json:"step"`
	Path string `json:"path"`
	// From is the digest of the content that was seen. Empty: the file was not there.
	From []byte `json:"from,omitempty"`
	To   []byte `json:"to"`
	// Diff is what the model is told when the write is done. It is made before the write, since the
	// old content is gone after it.
	Diff string `json:"diff,omitempty"`
}

type textState struct {
	// Record is the number of the record that made the text due. Its key is made from it.
	Record uint64 `json:"record"`
	Text   string `json:"text"`
	Report bool   `json:"report,omitempty"`
	// Cause is why there is no answer, for a report.
	Cause   Cause    `json:"cause,omitempty"`
	Answers []uint64 `json:"answers,omitempty"`
	// Walled says that a stop came after the text became due, so that it is not sent.
	Walled bool `json:"walled,omitempty"`
}

type runningCommand struct {
	Script     string `json:"script"`
	Device     string `json:"device"`
	DeadlineNs int64  `json:"deadline_ns"`
}

type useState struct {
	Record uint64 `json:"record"`
	Model  string `json:"model"`
	Usage  Usage  `json:"usage"`
}

// record is one write to the log. What it holds is applied in the order of the fields.
type record struct {
	// Start says that the brain started with work to take up.
	Start bool         `json:"start,omitempty"`
	Begin *beginEntry  `json:"begin,omitempty"`
	Notes []noteEntry  `json:"notes,omitempty"`
	Stop  *stopEntry   `json:"stop,omitempty"`
	Reply *answerEntry `json:"answer,omitempty"`
	// Write is what the brain is about to do to a file.
	Write *writeIntent `json:"write,omitempty"`
	// Spent is a call of the model that gave no answer to keep and is paid all the same.
	Spent *spentEntry `json:"spent,omitempty"`
	// Waits is the place of the call that begins to wait for a command.
	Waits    *int                      `json:"waits,omitempty"`
	Running  map[string]runningCommand `json:"running,omitempty"`
	Results  []resultEntry             `json:"results,omitempty"`
	Ended    []string                  `json:"ended,omitempty"`
	Text     *textState                `json:"text,omitempty"`
	TextEnds []uint64                  `json:"text_ends,omitempty"`
	Summary  *summaryEntry             `json:"summary,omitempty"`
}

type beginEntry struct {
	Prefix prefix `json:"prefix"`
	AtNs   int64  `json:"at_ns"`
}

// noteEntry is something that the model is told.
type noteEntry struct {
	Text string `json:"text"`
	// Said is the person's words, when the note is a person's input.
	Said  string `json:"said,omitempty"`
	Input uint64 `json:"input,omitempty"`
	// Uncertain names an action of which the brain cannot tell what became.
	Uncertain string `json:"uncertain,omitempty"`
	// Repeats says that the note tells the model that it repeats itself.
	Repeats bool `json:"repeats,omitempty"`
}

type stopEntry struct {
	Reason string `json:"reason"`
	// Report says that a report is owed. A stop for a cancel or a halt without a task owes none.
	Report bool `json:"report,omitempty"`
	// Stuck says why the brain has given up and needs a person, when it has.
	Stuck string `json:"stuck,omitempty"`
	// Cause is what the model's API told of it, for a stop that one of its failures made.
	Cause Cause `json:"cause,omitempty"`
}

type answerEntry struct {
	Raw       []byte   `json:"raw"`
	Text      string   `json:"text,omitempty"`
	Calls     []Call   `json:"calls,omitempty"`
	Stop      StopKind `json:"stop_kind,omitempty"`
	Model     string   `json:"model"`
	Usage     Usage    `json:"usage"`
	CostMicro uint64   `json:"cost_micro,omitempty"`
	AtNs      int64    `json:"at_ns"`
}

type spentEntry struct {
	Model     string `json:"model"`
	Usage     Usage  `json:"usage"`
	CostMicro uint64 `json:"cost_micro,omitempty"`
}

type resultEntry struct {
	Call    int    `json:"call"`
	Text    string `json:"text"`
	IsError bool   `json:"is_error,omitempty"`
	// Breaks says that the call did not end done, so that the calls after it are not run.
	Breaks bool `json:"breaks,omitempty"`
	// BadCall says that the call could not be read or names no tool.
	BadCall bool `json:"bad_call,omitempty"`
	// Read and Changed name a file that the call read or changed.
	Read       string `json:"read,omitempty"`
	Changed    string `json:"changed,omitempty"`
	FailedEdit string `json:"failed_edit,omitempty"`
	Uncertain  string `json:"uncertain,omitempty"`
}

type summaryEntry struct {
	Turns []Turn `json:"turns"`
	// Small says that the summary gained less than a tenth.
	Small bool `json:"small,omitempty"`
}

// openCall is the first call of the newest answer that has no result, or -1.
func (s *state) openCall() int {
	if s.Answer == nil {
		return -1
	}
	return slices.IndexFunc(s.Answer.Calls, func(c callState) bool { return !c.Done })
}

// say adds a block to the conversation, after the results that are still awaited.
func (s *state) say(block Block) {
	if s.openCall() >= 0 {
		s.Waiting = append(s.Waiting, block)
		return
	}
	s.userTurn(block)
}

func (s *state) userTurn(blocks ...Block) {
	if n := len(s.Turns); n > 0 && s.Turns[n-1].Role == RoleUser {
		s.Turns[n-1].Blocks = append(slices.Clip(s.Turns[n-1].Blocks), blocks...)
		return
	}
	s.Turns = append(s.Turns, Turn{Role: RoleUser, Blocks: blocks})
}

// apply takes a record with its number into the state.
func (s *state) apply(number uint64, r *record) {
	if r.Start {
		s.Starts++
		return
	}
	s.Starts = 0
	if r.Begin != nil {
		if s.Prefix != nil && !s.Prefix.equal(r.Begin.Prefix) {
			s.flatten()
		}
		s.Prefix = &r.Begin.Prefix
		s.Task, s.Stuck = &taskState{StartNs: r.Begin.AtNs}, ""
	}
	for _, note := range r.Notes {
		s.applyNote(note)
	}
	if r.Stop != nil {
		s.Wall = number
		s.applyStop(r.Stop)
	}
	if r.Reply != nil {
		s.applyAnswer(number, r.Reply)
	}
	if spent := r.Spent; spent != nil {
		s.Billed = &useState{Record: number, Model: spent.Model, Usage: spent.Usage}
		if s.Task != nil {
			s.Task.CostMicro += spent.CostMicro
		}
	}
	if r.Waits != nil && s.Answer != nil {
		s.Answer.Calls[*r.Waits].Waits = true
	}
	if w := r.Write; w != nil && s.Answer != nil {
		call := &s.Answer.Calls[w.Call]
		call.Step, call.Write = w.Step, w
	}
	for key, command := range r.Running {
		if s.Running == nil {
			s.Running = map[string]runningCommand{}
		}
		s.Running[key] = command
	}
	for _, result := range r.Results {
		s.applyResult(result)
	}
	for _, key := range r.Ended {
		delete(s.Running, key)
	}
	if r.Text != nil {
		text := *r.Text
		text.Record = number
		s.Texts = append(s.Texts, text)
		s.Unanswered = nil
		if text.Report {
			s.ReportDue, s.ReportCause, s.Reported = "", CauseOther, nil
		} else {
			// An answer without a call ends its task.
			s.Task = nil
		}
	}
	for _, ended := range r.TextEnds {
		s.Texts = slices.DeleteFunc(s.Texts, func(t textState) bool { return t.Record == ended })
	}
	if r.Summary != nil {
		s.Turns = r.Summary.Turns
		if s.Task != nil {
			if r.Summary.Small {
				s.Task.SmallSummaries++
			} else {
				s.Task.SmallSummaries = 0
			}
		}
		s.Use = nil
	}
}

func (s *state) applyNote(note noteEntry) {
	s.say(Block{Text: note.Text})
	if note.Input != 0 {
		s.Unanswered = append(s.Unanswered, note.Input)
		s.Stopped = false
	}
	if s.Task != nil {
		if note.Input != 0 {
			// The model has something new to go by, and an input ends a wait early.
			s.Task.Last, s.Task.Same, s.Task.Warned = "", 0, false
		}
		if note.Said != "" {
			s.Task.Said = append(s.Task.Said, note.Said)
		}
		if note.Repeats {
			s.Task.Warned = true
		}
		if note.Uncertain != "" {
			s.Task.Uncertain = append(s.Task.Uncertain, note.Uncertain)
		}
	}
	// What arrives after a stop, other than a new input, is given to the model with the next input.
	if !s.Stopped {
		s.Unseen = true
	}
}

func (s *state) applyStop(stop *stopEntry) {
	s.Stopped, s.Unseen = true, false
	if stop.Stuck != "" {
		s.Stuck = stop.Stuck
	}
	if s.Answer != nil {
		s.Answer.Walled = true
	}
	for i := range s.Texts {
		s.Texts[i].Walled = true
	}
	if s.Task == nil {
		return
	}
	s.say(Block{Text: "The task was stopped: " + stop.Reason + "."})
	if stop.Report {
		s.ReportDue, s.ReportCause, s.Reported = stop.Reason, stop.Cause, s.Task
	}
	s.Task = nil
}

// flatten drops the provider's answers as they came, so that a request no longer depends on the
// start it was made with. Their text and calls stay.
func (s *state) flatten() {
	for i := range s.Turns {
		s.Turns[i].Raw = nil
	}
}

func (s *state) applyAnswer(number uint64, a *answerEntry) {
	s.Unseen = false
	s.Use = &useState{Record: number, Model: a.Model, Usage: a.Usage}
	s.Billed = s.Use
	if s.Task != nil {
		s.Task.Steps++
		s.Task.CostMicro += a.CostMicro
	}
	// A refusal's record is its stop as well, so the calls of it are never looked at.
	switch a.Stop {
	case StopCutOff:
		if s.Task != nil {
			s.Task.CutOffs++
		}
		s.userTurn(Block{Text: "Your last answer was cut off at the limit for its length. Nothing of it was sent or run. Go on in smaller parts."})
		s.Unseen = true
		return
	case StopRefused:
		return
	}
	if s.Task != nil {
		s.Task.CutOffs = 0
	}
	if len(a.Calls) == 0 && strings.TrimSpace(a.Text) == "" {
		// A turn without content is one that the provider takes no request with.
		if s.Task != nil {
			s.Task.Empties++
		}
		s.userTurn(Block{Text: "Your last answer was empty. Go on with the task, or say what was done."})
		s.Unseen = true
		return
	}
	if s.Task != nil {
		s.Task.Empties = 0
	}
	s.Turns = append(s.Turns, Turn{Role: RoleAssistant, Raw: a.Raw, Text: a.Text, Calls: a.Calls})
	if len(a.Calls) == 0 {
		return
	}
	s.Answer = &answerState{Record: number, AtNs: a.AtNs}
	for _, call := range a.Calls {
		s.Answer.Calls = append(s.Answer.Calls, callState{Call: call})
	}
}

func (s *state) applyResult(result resultEntry) {
	if s.Answer == nil {
		return
	}
	call := &s.Answer.Calls[result.Call]
	call.Done, call.Result, call.IsError, call.Write = true, result.Text, result.IsError, nil
	if result.Breaks {
		s.Answer.Broken = true
	}
	if task := s.Task; task != nil {
		if result.Read != "" && !slices.Contains(task.Read, result.Read) {
			task.Read = append(task.Read, result.Read)
		}
		if result.Changed != "" {
			if !slices.Contains(task.Changed, result.Changed) {
				task.Changed = append(task.Changed, result.Changed)
			}
			delete(task.FailedEdits, result.Changed)
		}
		if result.FailedEdit != "" {
			if task.FailedEdits == nil {
				task.FailedEdits = map[string]int{}
			}
			task.FailedEdits[result.FailedEdit]++
		}
		if result.Uncertain != "" {
			task.Uncertain = append(task.Uncertain, result.Uncertain)
		}
		if result.BadCall {
			task.BadCalls++
		} else {
			task.BadCalls = 0
		}
		signature := strings.Join([]string{call.Call.Name, string(call.Call.Input), result.Text}, "\x00")
		if signature == task.Last {
			task.Same++
		} else {
			task.Last, task.Same = signature, 1
		}
	}
	if s.openCall() >= 0 {
		return
	}
	blocks := make([]Block, 0, len(s.Answer.Calls)+len(s.Waiting))
	for _, c := range s.Answer.Calls {
		blocks = append(blocks, Block{CallID: c.Call.ID, Text: c.Result, IsError: c.IsError})
	}
	s.userTurn(append(blocks, s.Waiting...)...)
	s.Waiting = nil
	if !s.Stopped {
		s.Unseen = true
	}
}
