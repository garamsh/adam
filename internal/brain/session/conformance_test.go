//go:build linux

package session_test

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/garamsh/adam/internal/brain"
	"github.com/garamsh/adam/internal/brain/anthropic"
	"github.com/garamsh/adam/internal/brain/session"
	"github.com/garamsh/adam/pkg/sdk/conformance"
)

// asSuiteSubject makes a process of this test binary the brain that the suite looks at.
const asSuiteSubject = "as-suite-subject"

func TestRunPassesTheSuiteOfABrain(t *testing.T) {
	t.Parallel()
	conformance.Run(t, "brain", conformance.Subject{Arguments: []string{asSuiteSubject}})
}

// suiteSubject is what the command does, with a model in the same process that does the lines of a
// text. The suite's start gives no way to a network, so the model is on the loopback.
func suiteSubject() error {
	model := httptest.NewServer(http.HandlerFunc(doLines))
	defer model.Close()
	return session.Main("test", session.Model{
		Provider: anthropic.Provider,
		New: func(key string, client *http.Client) brain.Provider {
			return anthropic.NewProvider(key, client, model.URL)
		},
	})
}

// doLines answers as a model that runs each line `run <script>` it was told, one a turn.
func doLines(w http.ResponseWriter, r *http.Request) {
	var request struct {
		Messages []struct {
			Content []struct{ Type, Text string }
		}
	}
	if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	var scripts []string
	done := 0
	for _, message := range request.Messages {
		for _, block := range message.Content {
			switch {
			case block.Type == "tool_use":
				done++
			// What was asked before a stop is not asked again.
			case strings.HasPrefix(block.Text, "The task was stopped"):
				scripts = scripts[:min(done, len(scripts))]
			case strings.HasPrefix(block.Text, "Message from "):
				for line := range strings.SplitSeq(block.Text, "\n") {
					if script, ok := strings.CutPrefix(line, "run "); ok {
						scripts = append(scripts, script)
					}
				}
			}
		}
	}
	start := map[string]any{"type": "text", "text": ""}
	delta := map[string]any{"type": "text_delta", "text": "done"}
	stop := "end_turn"
	if done < len(scripts) {
		input, err := json.Marshal(map[string]string{"command": scripts[done]})
		if err != nil {
			http.Error(w, err.Error(), http.StatusInternalServerError)
			return
		}
		start = map[string]any{"type": "tool_use", "id": fmt.Sprintf("call-%d", done), "name": "run", "input": map[string]any{}}
		delta = map[string]any{"type": "input_json_delta", "partial_json": string(input)}
		stop = "tool_use"
	}
	w.Header().Set("Content-Type", "text/event-stream")
	usage := map[string]int{"input_tokens": 1, "output_tokens": 1}
	for _, event := range []map[string]any{
		{"type": "message_start", "message": map[string]any{"id": "msg", "type": "message", "role": "assistant", "model": "m", "content": []any{}, "usage": usage}},
		{"type": "content_block_start", "index": 0, "content_block": start},
		{"type": "content_block_delta", "index": 0, "delta": delta},
		{"type": "content_block_stop", "index": 0},
		{"type": "message_delta", "delta": map[string]string{"stop_reason": stop}, "usage": usage},
		{"type": "message_stop"},
	} {
		data, err := json.Marshal(event)
		if err != nil {
			return
		}
		_, _ = io.WriteString(w, "event: "+event["type"].(string)+"\ndata: "+string(data)+"\n\n")
	}
}
