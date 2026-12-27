//go:build linux

package bot_test

import (
	"bufio"
	"context"
	"os"
	"strconv"
	"strings"
	"syscall"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/encoding/protojson"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
)

// part is something of a body that is not on this branch yet.
type part string

const (
	bodyServer part = "the core's server of the Body contract (adam#3)"
	actionWay  part = "the core's way for actions (adam#3)"
	gateway    part = "the launcher's gateway (adam#61)"
	baseURL    part = "the brain's setting base_url (adam#5)"
)

// missing holds what is not there. The pull request that brings a part takes it out of here.
var missing = map[part]bool{bodyServer: true, actionWay: true, gateway: true, baseURL: true}

// allVariable makes every scenario run, to see how far the parts of a branch get.
const allVariable = "ADAM_BOT_ALL"

// needs skips a test with one line that names what it waits for.
func needs(t *testing.T, parts ...part) {
	t.Helper()
	var waits []string
	for _, p := range parts {
		if missing[p] {
			waits = append(waits, string(p))
		}
	}
	if len(waits) > 0 && os.Getenv(allVariable) == "" {
		t.Skip("blocked: " + strings.Join(waits, "; "))
	}
}

// scenario is a running bot, once every part that a task needs is there.
func scenario(t *testing.T, change func(spec map[string]any)) *bot {
	t.Helper()
	needs(t, bodyServer, actionWay, gateway, baseURL)
	b := newBot(t, change)
	b.start()
	b.wait("the body takes what is said", func() bool {
		ctx, cancel := context.WithTimeout(t.Context(), within)
		defer cancel()
		return b.command(ctx, "status", name).Run() == nil
	})
	return b
}

// said follows the events from the first one until the brain says something.
func (b *bot) said() string {
	b.t.Helper()
	ctx, cancel := context.WithTimeout(b.t.Context(), within)
	defer cancel()
	command := b.command(ctx, "events", name, "--after", "0", "--json")
	output, err := command.StdoutPipe()
	require.NoError(b.t, err)
	require.NoError(b.t, command.Start())
	defer func() {
		cancel()
		_ = command.Wait()
	}()
	lines := bufio.NewScanner(output)
	lines.Buffer(nil, 16<<20)
	for lines.Scan() {
		event := &bodyv1alpha1.Event{}
		require.NoError(b.t, protojson.Unmarshal(lines.Bytes(), event))
		if said := event.GetSaid(); said != nil {
			return said.GetSay().GetText()
		}
	}
	require.FailNow(b.t, "the brain said nothing", "%v", lines.Err())
	return ""
}

func TestOneBot_ATaskRunsACommandChangesAFileAndIsAnswered(t *testing.T) {
	b := scenario(t, nil)

	b.adam("say", name, `Do this.
run echo first > note
call edit {"path":"/work/note","old":"first","new":"second"}`)

	assert.Equal(t, "done", b.said())
	assert.Equal(t, "second\n", b.file("note"))
}

func TestOneBot_AHaltEndsTheCommandThatRuns(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo started > began; sleep 30; echo ended > end")
	b.wait("the command runs", func() bool { return b.file("began") != "" })

	answer := b.adam("halt", name)

	// `demo is halted by halt <number>; ...`
	_, after, _ := strings.Cut(answer, "by halt ")
	number, _, _ := strings.Cut(after, ";")
	_, err := strconv.ParseUint(number, 10, 64)
	require.NoError(t, err, answer)
	b.adam("resume", name, number)
	b.adam("say", name, "run echo next > next")
	b.wait("the next command runs", func() bool { return b.file("next") != "" })
	assert.Empty(t, b.file("end"))
}

func TestOneBot_ACoreThatWasKilledGoesOnAndDoesNothingTwice(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo once >> count; sleep 5; echo ended > end")
	b.wait("the command runs", func() bool { return b.file("count") != "" })
	cores := b.processes("adam-core")
	require.Len(t, cores, 1)

	require.NoError(t, syscall.Kill(cores[0], syscall.SIGKILL))

	assert.Equal(t, "done", b.said())
	assert.Equal(t, "ended\n", b.file("end"))
	assert.Equal(t, "once\n", b.file("count"))
}

func TestOneBot_ATaskStopsAtItsCostLimit(t *testing.T) {
	// One token costs a dollar and a task may cost a millionth of one, so the first answer reaches
	// the limit.
	b := scenario(t, func(spec map[string]any) {
		brain, _ := plugin(t, spec, "llm")["brain"].(map[string]any)
		settings, _ := brain["settings"].(map[string]any)
		settings["limits"] = map[string]any{"max_cost_microusd": 1}
		models, _ := settings["models"].([]any)
		model, _ := models[0].(map[string]any)
		model["price"] = map[string]any{"input": 1_000_000_000_000, "output": 1_000_000_000_000}
	})

	b.adam("say", name, "run echo ran > note")

	// The brain reports what is done and what is left, and asks the model for no more.
	assert.NotEqual(t, "done", b.said())
}

func TestOneBot_AToolOfAToolServerIsCalled(t *testing.T) {
	b := scenario(t, nil)

	b.adam("say", name, "call web__count {}")

	assert.Equal(t, "done", b.said())
	assert.EqualValues(t, 1, b.calls.Load())
}
