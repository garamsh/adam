package cli

import (
	"fmt"
	"io"
	"strings"
	"unicode"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

// printable keeps a text of a model or a program from driving the terminal it is shown on.
func printable(text string) string {
	return strings.Map(func(r rune) rune {
		// unicode.IsPrint leaves out the spaces other than U+0020 and the two joiners of letters and
		// emoji, which drive nothing.
		if r == '\n' || r == '\t' || unicode.IsPrint(r) || unicode.Is(unicode.Zs, r) || r == '\u200c' || r == '\u200d' {
			return r
		}
		return unicode.ReplacementChar
	}, text)
}

// escapeControls writes the control characters that protojson leaves as they are, DEL and U+0080
// to U+009F, in JSON's escaped form. They stand only in strings, so the line says the same.
func escapeControls(line []byte) string {
	var b strings.Builder
	for _, r := range string(line) {
		if r >= 0x7f && r <= 0x9f {
			fmt.Fprintf(&b, "\\u%04x", r)
			continue
		}
		b.WriteRune(r)
	}
	return b.String()
}

func writeEvent(out io.Writer, event *bodyv1alpha1.Event) error {
	text := fmt.Sprintf("%d %s %s %s", event.GetId(), event.GetTime().AsTime().Local().Format("15:04:05"),
		event.GetSource(), eventText(event))
	// Lines that follow the first are set in, so that no text looks like an event of its own.
	_, err := fmt.Fprintln(out, strings.ReplaceAll(printable(text), "\n", "\n    "))
	return err
}

func eventText(event *bodyv1alpha1.Event) string {
	switch data := event.GetData().(type) {
	case *bodyv1alpha1.Event_Input:
		input := data.Input.GetInput()
		return fmt.Sprintf("input %d to %s: %s", input.GetNumber(), data.Input.GetBrain(), input.GetSaid().GetHeard().GetText())
	case *bodyv1alpha1.Event_Said:
		return "said: " + data.Said.GetSay().GetText()
	case *bodyv1alpha1.Event_ActionSent:
		content := data.ActionSent.GetContent()
		return fmt.Sprintf("action %s: %s on %s", data.ActionSent.GetRepeatKey(), content.GetType(), content.GetDevice())
	case *bodyv1alpha1.Event_ActionOutput:
		piece := data.ActionOutput.GetPiece()
		return fmt.Sprintf("output of %s: %d bytes of %s", data.ActionOutput.GetRepeatKey(), len(piece.GetData()), piece.GetStream())
	case *bodyv1alpha1.Event_ActionEnded:
		end := data.ActionEnded.GetEnd()
		return fmt.Sprintf("end of %s: %s %s", data.ActionEnded.GetRepeatKey(),
			enumText(end.GetOutcome(), "OUTCOME_"), end.GetMessage())
	case *bodyv1alpha1.Event_ActionLearned:
		return "more is known of " + data.ActionLearned.GetAnswer().GetRepeatKey()
	case *bodyv1alpha1.Event_Brain:
		return fmt.Sprintf("%s is %s %s", data.Brain.GetBrain(),
			enumText(data.Brain.GetActivity(), "BRAIN_ACTIVITY_"), data.Brain.GetMessage())
	case *bodyv1alpha1.Event_ModelUsed:
		return data.ModelUsed.GetBrain() + " called a model"
	case *bodyv1alpha1.Event_Plugin:
		state := "ended"
		if data.Plugin.GetRunning() {
			state = "runs"
		}
		return fmt.Sprintf("plugin %s %s %s", data.Plugin.GetPlugin(), state, data.Plugin.GetReason())
	case *bodyv1alpha1.Event_Unit:
		state := "is away"
		if data.Unit.GetRegistered() {
			state = "is there"
		}
		return fmt.Sprintf("unit %s %s %s", data.Unit.GetUnit(), state, data.Unit.GetReason())
	case *bodyv1alpha1.Event_Halt:
		return haltText(data.Halt)
	case *bodyv1alpha1.Event_Erased:
		return "part of a conversation that is forgotten"
	case *bodyv1alpha1.Event_Forgotten:
		return "the conversation of " + data.Forgotten.GetBrain() + " is forgotten"
	case *bodyv1alpha1.Event_Spec:
		return fmt.Sprintf("revision %d of the spec is in force", data.Spec.GetRevision())
	}
	return event.GetType()
}

type enum interface{ String() string }

func enumText(value enum, prefix string) string {
	return strings.ReplaceAll(strings.ToLower(strings.TrimPrefix(value.String(), prefix)), "_", " ")
}

func haltText(halt *bodyv1alpha1.HaltState) string {
	if !halt.GetHalted() {
		return "not halted"
	}
	text := fmt.Sprintf("halted by %s, halt %d", halt.GetBy(), halt.GetNumber())
	if halt.GetReason() != "" {
		text += ": " + halt.GetReason()
	}
	return text
}

func writeStatus(out io.Writer, name string, status *bodyv1alpha1.Status) {
	var b strings.Builder
	fmt.Fprintf(&b, "%s: %s\n", name, haltText(status.GetHalt()))
	fmt.Fprintf(&b, "spec revision %d, last event %d\n", status.GetRevision(), status.GetLastEvent())
	// A body with no spec has no work, but it is not ready for any either.
	switch {
	case status.GetRevision() == 0:
		b.WriteString("starting: it has no spec yet\n")
	case status.GetIdle():
		b.WriteString("idle\n")
	}
	if status.GetDiskFull() {
		b.WriteString("the disk is full: nothing new is taken\n")
	}
	if !status.GetLauncherAnswers() {
		b.WriteString("the launcher does not answer\n")
	}
	for _, brain := range status.GetBrains() {
		activity := brain.GetActivity()
		if activity != corev1alpha1.BrainActivity_BRAIN_ACTIVITY_UNSPECIFIED {
			fmt.Fprintf(&b, "brain %s: %s %s\n", brain.GetBrain(), enumText(activity, "BRAIN_ACTIVITY_"), brain.GetMessage())
		}
	}
	for _, plugin := range status.GetPlugins() {
		state := "not running"
		if plugin.GetRunning() {
			state = "running"
		}
		fmt.Fprintf(&b, "plugin %s: %s %s\n", plugin.GetPlugin(), state, plugin.GetReason())
	}
	for _, unit := range status.GetUnits() {
		state := "away"
		if unit.GetRegistered() {
			state = "registered"
		}
		fmt.Fprintf(&b, "unit %s: %s %s\n", unit.GetUnit(), state, unit.GetReason())
	}
	for _, key := range status.GetOpenActions() {
		fmt.Fprintf(&b, "open action %s\n", key)
	}
	fmt.Fprint(out, printable(b.String()))
}
