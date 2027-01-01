package brain_test

import (
	"encoding/json"
	"fmt"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	toolsv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/tools/v1alpha1"
)

const toolsDevice = 4

func list(t *testing.T, from, to int) []byte {
	tools := &toolsv1.ToolList{}
	for i := from; i < to; i++ {
		tools.Tools = append(tools.Tools, &toolsv1.Tool{
			Name:            fmt.Sprintf("tool%03d", i),
			Description:     fmt.Sprintf("Does the thing number %03d.", i),
			ArgumentsSchema: `{"type":"object","properties":{"n":{"type":"integer"}},"required":["n"]}`,
		})
	}
	data, err := proto.Marshal(tools)
	require.NoError(t, err)
	return data
}

func withTools(t *testing.T, n int) *world {
	w := newWorld(t)
	w.devices = append(w.devices, device(t, toolsDevice, "docs", "tools/v1alpha1", &toolsv1.Values{Server: "docs"}))
	w.lists[toolsDevice] = list(t, 0, n)
	return w
}

// start is what comes before the conversation, in every request.
func starts(t *testing.T, m *model) []string {
	var starts []string
	for _, request := range m.requests {
		request.Turns = nil
		data, err := json.Marshal(request)
		require.NoError(t, err)
		starts = append(starts, string(data))
	}
	return starts
}

func toolNames(m *model) []string {
	var names []string
	for _, tool := range m.requests[0].Tools {
		names = append(names, tool.Name)
	}
	return names
}

func TestServiceRunGivesTools(t *testing.T) {
	t.Parallel()
	six := []string{"run", "wait", "stop", "read", "edit", "write"}
	for name, test := range map[string]struct {
		tools int
		want  []string
	}{
		"5 tools are all given":       {5, append(six, "docs__tool000", "docs__tool001", "docs__tool002", "docs__tool003", "docs__tool004")},
		"14 tools make twenty in all": {14, nil},
		"20 tools are looked up":      {20, append(six, "find_tools", "call_tool")},
		"200 tools are looked up":     {200, append(six, "find_tools", "call_tool")},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			w := withTools(t, test.tools)
			m := newModel(calls(run("echo a")), text("done"))
			w.say("hello")
			w.run(m, settings(), w.saidTimes(1))

			if test.want == nil {
				assert.Len(t, m.requests[0].Tools, 20)
				return
			}
			assert.Equal(t, test.want, toolNames(m))
		})
	}
}

// The start of the requests of a task stays the same bytes while a tool is looked up, one comes and
// one goes away.
func TestServiceRunKeepsTheStartOfTheRequest(t *testing.T) {
	t.Parallel()
	for _, n := range []int{5, 20, 200} {
		t.Run(fmt.Sprintf("%d tools", n), func(t *testing.T) {
			t.Parallel()
			w := withTools(t, n)
			changed := list(t, 1, n+1)
			// The first tool goes away and one comes while the command runs.
			w.onSend["echo a"] = func() {
				w.lists[toolsDevice] = changed
				w.toolList(toolsDevice)
			}
			added := fmt.Sprintf("docs__tool%03d", n)
			m := newModel(
				calls(use{"find_tools", `{"query":"number 003"}`}),
				calls(run("echo a")),
				calls(use{"call_tool", fmt.Sprintf(`{"name":%q,"arguments":{"n":1}}`, added)}),
				calls(use{"call_tool", `{"name":"docs__tool000","arguments":{"n":1}}`}),
				calls(use{"call_tool", `{"name":"docs__tool003","arguments":{"n":"one"}}`}),
				calls(use{"docs__tool002", `{"n":2}`}),
				text("done"),
			)
			w.say("hello")
			w.run(m, settings(), w.saidTimes(1))

			got := starts(t, m)
			require.Len(t, got, 7)
			for _, start := range got[1:] {
				assert.Equal(t, got[0], start)
			}
			assert.True(t, requestsHold(m, "Does the thing number 003."), "the tool was not looked up")
			assert.True(t, requestsHold(m, "answer of "+fmt.Sprintf("tool%03d", n)), "the new tool was not called")
			assert.True(t, requestsHold(m, "the tool docs__tool000 is away"))
			assert.True(t, requestsHold(m, "The tool docs__tool003: "), "the wrong arguments were not answered with the description")
			assert.True(t, requestsHold(m, "answer of tool002"), "a call by name was not taken")
			assert.Equal(t, []string{"echo a", fmt.Sprintf(`call tool%03d {"n":1}`, n), `call tool002 {"n":2}`}, w.ran)
		})
	}
}

func TestServiceRunPutsALargeResultOfAToolServerIntoAFile(t *testing.T) {
	t.Parallel()
	w := withTools(t, 1)
	w.large = 20_000
	m := newModel(calls(use{"docs__tool000", `{"n":1}`}), text("done"))
	spec := settings()
	spec.ResultsFolder = "/results"
	w.say("hello")
	w.run(m, spec, w.saidTimes(1))

	require.Len(t, w.files, 1)
	for path, content := range w.files {
		assert.Contains(t, path, "/results/")
		assert.Len(t, content, 20_001)
		assert.True(t, requestsHold(m, "All of it is in "+plain(path)))
	}
}

func TestServiceRunTellsOfADeviceThatWentAway(t *testing.T) {
	t.Parallel()
	w := withTools(t, 1)
	w.onSend["echo a"] = func() { w.takeAway(toolsDevice) }
	m := newModel(calls(run("echo a")), text("done"))
	w.say("hello")
	w.run(m, settings(), w.saidTimes(1))

	assert.True(t, requestsHold(m, "The device docs went away."))
}
