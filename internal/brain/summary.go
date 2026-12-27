package brain

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
)

const summaryInstruction = `The conversation so far is about to be replaced by a summary that you write now. Do not call a tool.
Write what is needed to go on: the goal, what was decided and why, what was tried and failed, what is left, and the next step.`

func turnChars(turn Turn) int {
	n := len(turn.Text)
	for _, call := range turn.Calls {
		n += len(call.Input)
	}
	for _, block := range turn.Blocks {
		n += len(block.Text)
	}
	return n
}

func tokensOf(turns []Turn) uint64 {
	n := 0
	for _, turn := range turns {
		n += turnChars(turn)
	}
	return uint64(n / charsPerToken)
}

// estimate is the size of the next request in tokens: what the provider counted for the last one and
// its answer, and a guess for what was added since.
func (s *service) estimate() uint64 {
	turns := s.state.Turns
	if use := s.state.Use; use != nil && use.Usage.Input+use.Usage.CacheRead+use.Usage.CacheWrite > 0 {
		last := len(turns)
		for last > 0 && turns[last-1].Role != RoleAssistant {
			last--
		}
		u := use.Usage
		return u.Input + u.CacheRead + u.CacheWrite + u.Output + tokensOf(turns[last:])
	}
	n := tokensOf(turns)
	if p := s.state.Prefix; p != nil {
		n += uint64(len(p.System) / charsPerToken)
	}
	return n
}

// summaryThreshold is the size at which a summary is due: a share of the model's window less the
// room for its answer.
func (s *service) summaryThreshold() uint64 {
	window, answer := uint64(s.model.GetWindowTokens()), uint64(s.model.GetMaxAnswerTokens())
	if window <= answer {
		return ^uint64(0)
	}
	return (window - answer) * summaryPercent / 100
}

// cut is where the newest part, which stays word for word, begins. It is a turn of the model, or
// the end when nothing stays.
func (s *service) cut() int {
	turns := s.state.Turns
	kept := min(uint64(keptTokens), s.summaryThreshold()/4)
	for i := len(turns) - 1; i > 0; i-- {
		if turns[i].Role == RoleAssistant && tokensOf(turns[i:]) >= kept {
			return i
		}
	}
	return len(turns)
}

// summarize replaces the older part of the conversation with a summary that the model writes, and
// writes it as a snapshot. After two tries without one it drops old tool outputs instead.
func (s *service) summarize(ctx context.Context) error {
	before := s.estimate()
	cut := s.cut()
	older := slices.Clone(s.state.Turns[:cut])
	ask := Block{Text: summaryInstruction}
	if n := len(older); n > 0 && older[n-1].Role == RoleUser {
		older[n-1].Blocks = append(slices.Clone(older[n-1].Blocks), ask)
	} else {
		older = append(older, Turn{Role: RoleUser, Blocks: []Block{ask}})
	}
	request := s.request()
	request.Turns = older
	for range 2 {
		answer, got, err := s.call(ctx, request)
		var failure *Failure
		switch {
		case errors.As(err, &failure):
			if failure.Kind == FailureKey || failure.Kind == FailureBlocked {
				return s.rejected(ctx, failure)
			}
			continue
		case err != nil:
			return err
		case !got:
			return nil
		}
		if err := s.spend(ctx, answer.Usage); err != nil {
			return err
		}
		switch {
		case answer.Stop != StopDone || answer.Text == "" || len(answer.Calls) > 0:
			continue
		}
		return s.writeSummary(ctx, before, s.afterSummary(answer.Text, s.state.Turns[cut:]))
	}
	return s.writeSummary(ctx, before, s.withoutOldOutputs())
}

func (s *service) writeSummary(ctx context.Context, before uint64, turns []Turn) error {
	after := tokensOf(turns)
	small := after >= before || (before-after)*100 < before*minimumSummaryCut
	if err := s.write(ctx, &record{Summary: &summaryEntry{Turns: turns, Small: small}}, nil, nil); err != nil {
		return err
	}
	return s.writeSnapshot(ctx)
}

// afterSummary is the conversation that follows a summary: the summary, the newest part as plain
// text, and what must not be left to the summary, taken from the log.
func (s *service) afterSummary(summary string, newest []Turn) []Turn {
	b := &strings.Builder{}
	fmt.Fprintf(b, "Summary of the conversation before this point:\n%s\n", summary)
	if len(newest) > 0 {
		b.WriteString("\nThe newest part, word for word:\n")
		for _, turn := range newest {
			writePlain(b, turn)
		}
	}
	if task := s.state.Task; task != nil {
		if len(task.Said) > 0 {
			fmt.Fprintf(b, "\nThe task, word for word:\n%s\n", task.Said[0])
			later := task.Said[1:]
			room := keptInputTokens * charsPerToken
			first := len(later)
			for first > 0 && room >= len(later[first-1]) {
				first--
				room -= len(later[first])
			}
			for _, said := range later[first:] {
				fmt.Fprintf(b, "\nLater message, word for word:\n%s\n", said)
			}
		}
		if len(task.Changed) > 0 {
			fmt.Fprintf(b, "\nFiles changed so far: %s\n", strings.Join(task.Changed, ", "))
		}
		if len(task.Uncertain) > 0 {
			fmt.Fprintf(b, "\nActions of which nobody can tell what became: %s\n", strings.Join(task.Uncertain, ", "))
		}
	}
	for key, command := range s.state.Running {
		fmt.Fprintf(b, "\nStill running: %s, handle %s\n", command.Script, key)
	}
	b.WriteString("\nGo on with the task.")
	return []Turn{{Role: RoleUser, Blocks: []Block{{Text: b.String()}}}}
}

func writePlain(b *strings.Builder, turn Turn) {
	if turn.Role == RoleAssistant {
		if turn.Text != "" {
			fmt.Fprintf(b, "You said: %s\n", turn.Text)
		}
		for _, call := range turn.Calls {
			fmt.Fprintf(b, "You called %s with %s\n", call.Name, call.Input)
		}
		return
	}
	for _, block := range turn.Blocks {
		if block.CallID != "" {
			fmt.Fprintf(b, "Result: %s\n", block.Text)
		} else {
			fmt.Fprintf(b, "%s\n", block.Text)
		}
	}
}

// withoutOldOutputs drops tool outputs, oldest first, until the conversation is small enough, and
// keeps the calls. An answer of the provider cannot follow a changed history, so none stays.
func (s *service) withoutOldOutputs() []Turn {
	turns := slices.Clone(s.state.Turns)
	for i := range turns {
		turns[i].Raw = nil
		turns[i].Blocks = slices.Clone(turns[i].Blocks)
	}
	for i := range len(turns) - 1 {
		for j := range turns[i].Blocks {
			if tokensOf(turns) <= s.summaryThreshold()/2 {
				return turns
			}
			if turns[i].Blocks[j].CallID != "" {
				turns[i].Blocks[j].Text = "[dropped to make room]"
			}
		}
	}
	return turns
}

// tooLong summarizes once when the provider finds a request too long.
func (s *service) tooLong(ctx context.Context) error {
	if s.askedTooLong {
		return s.rejected(ctx, &Failure{Kind: FailureRejected, Reason: "the request is too long, also after a summary"})
	}
	s.askedTooLong = true
	return s.summarize(ctx)
}

// request is the next request, built from the state and the spec alone.
func (s *service) request() Request {
	request := Request{Model: s.model.GetName(), MaxTokens: int(s.model.GetMaxAnswerTokens()), Window: int(s.model.GetWindowTokens()), Turns: s.state.Turns}
	if p := s.state.Prefix; p != nil {
		request.System, request.Tools = p.System, p.Tools
	}
	return request
}
