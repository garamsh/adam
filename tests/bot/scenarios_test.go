//go:build linux

package bot_test

import (
	"bufio"
	"context"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/protobuf/encoding/protojson"

	bodyv1beta1 "github.com/garamsh/adam/sdk/go/contract/adam/body/v1beta1"
	textv1beta2 "github.com/garamsh/adam/sdk/go/contract/adam/text/v1beta2"
	"github.com/garamsh/adam/tests/reach"
)

// scenario is a running bot that takes what is said.
func scenario(t *testing.T, change func(spec map[string]any)) *bot {
	t.Helper()
	scenariosAsked.Add(1)
	if os.Getenv(reach.Authority) == "" {
		t.Skip(noCA)
	}
	scenariosRan.Add(1)
	b := newBot(t, change)
	b.start()
	b.ready()
	return b
}

// countCall asks for the tool server's one tool. The brain puts the connection's name in front of it.
const countCall = "call web__count {}"

// registered waits until a connection of the spec has registered its devices. The status names a unit with the
// connection in front, `web/web`.
func (b *bot) registered(unit string) {
	b.t.Helper()
	var status string
	defer func() {
		if b.t.Failed() {
			b.t.Logf("status:\n%s", status)
		}
	}()
	b.wait(unit+" registers", func() bool {
		status = b.adam("status", name)
		return strings.Contains(status, "unit "+unit+": registered")
	})
}

// ready waits until the core has the brain of the spec: it answers before `adam run` has given it one.
func (b *bot) ready() {
	b.t.Helper()
	b.wait("the body has its brain", func() bool {
		ctx, cancel := context.WithTimeout(b.t.Context(), within)
		defer cancel()
		status, err := b.command(ctx, "status", name).Output()
		return err == nil && strings.Contains(string(status), "plugin llm: running")
	})
}

// said follows the events from the first one until the brain has said something this many times, and
// returns the text of the last of them.
func (b *bot) said(times int) string {
	b.t.Helper()
	return b.say(times).GetText()
}

// say is like said, and returns all that the last of them holds.
func (b *bot) say(times int) *textv1beta2.Say {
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
		event := &bodyv1beta1.Event{}
		require.NoError(b.t, protojson.Unmarshal(lines.Bytes(), event))
		if said := event.GetSaid(); said != nil {
			if times--; times == 0 {
				return said.GetSay()
			}
		}
	}
	require.FailNow(b.t, "the brain said too little", "%v", lines.Err())
	return nil
}

func TestOneBot_ATaskRunsACommandChangesAFileAndIsAnswered(t *testing.T) {
	b := scenario(t, nil)

	b.adam("say", name, `Do this.
run echo first > note
call edit {"path":"/work/note","old":"first","new":"second"}`)

	assert.Equal(t, "done", b.said(1))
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

func TestOneBot_ACancelEndsTheCommandThatRunsAndTheNextTaskGoesOn(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo started > began; sleep 30; echo ended > end")
	b.wait("the command runs", func() bool { return b.file("began") != "" })

	b.cancel()
	assert.Contains(t, b.said(1), "cancelled by the host")
	b.adam("say", name, "run echo next > next")

	assert.Equal(t, "done", b.said(2))
	assert.Equal(t, "next\n", b.file("next"))
	assert.Empty(t, b.file("end"))
}

// cancel asks the brain to stop its task, over the Body contract: the command line has no such command.
func (b *bot) cancel() {
	b.t.Helper()
	conn, err := grpc.NewClient("unix:"+filepath.Join(b.folder(), "body.sock"),
		grpc.WithTransportCredentials(insecure.NewCredentials()))
	require.NoError(b.t, err)
	defer func() { assert.NoError(b.t, conn.Close()) }()
	ctx, cancel := context.WithTimeout(b.t.Context(), within)
	defer cancel()
	_, err = bodyv1beta1.NewBodyServiceClient(conn).Cancel(ctx, &bodyv1beta1.CancelRequest{Key: "cancel-1"})
	require.NoError(b.t, err)
}

// kill ends the one process of the body that is this program, and waits for the one that takes its
// place.
func (b *bot) kill(program string) {
	b.t.Helper()
	found := b.processes(program)
	require.Len(b.t, found, 1)
	require.NoError(b.t, syscall.Kill(found[0], syscall.SIGKILL))
	b.wait("another "+program+" runs", func() bool {
		now := b.processes(program)
		return len(now) == 1 && now[0] != found[0]
	})
}

func TestOneBot_ABrainThatWasKilledGoesOnAndDoesNothingTwice(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo once >> count; sleep 5; echo ended > end")
	b.wait("the command runs", func() bool { return b.file("count") != "" })

	b.kill("adam-brain-llm")

	assert.Equal(t, "done", b.said(1))
	assert.Equal(t, "ended\n", b.file("end"))
	assert.Equal(t, "once\n", b.file("count"))
}

func TestOneBot_CommandsAndFilesThatWereKilledComeBackAndDoNothingTwice(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo once >> count; sleep 5; echo ended > end")
	b.wait("the command runs", func() bool { return b.file("count") != "" })

	b.kill("adam-sandbox")

	// A command outlives its connection.
	assert.Equal(t, "done", b.said(1))
	assert.Equal(t, "ended\n", b.file("end"))
	assert.Equal(t, "once\n", b.file("count"))
}

func TestOneBot_AToolServersConnectionThatWasKilledComesBack(t *testing.T) {
	b := scenario(t, nil)
	b.registered("web/web")
	b.adam("say", name, countCall)
	assert.Equal(t, "done", b.said(1))

	b.kill("adam-tools")

	// A call that comes while the connection is away is refused, and the status keeps the unit over such a
	// time. So it is asked until the server was called.
	answers := 1
	b.wait("the tool is called again", func() bool {
		b.adam("say", name, countCall)
		answers++
		assert.Equal(t, "done", b.said(answers))
		return b.calls.Load() > 1
	})
	assert.EqualValues(t, 2, b.calls.Load())
}

func TestOneBot_AStoppedBodyRunsAgainWhereItWas(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo once >> count")
	assert.Equal(t, "done", b.said(1))

	b.stop()
	b.start()
	b.ready()
	b.adam("say", name, "run echo next > next")

	// What was said before the stop is kept, and what was done is not done again.
	assert.Equal(t, "done", b.said(2))
	assert.Equal(t, "next\n", b.file("next"))
	assert.Equal(t, "once\n", b.file("count"))
}

func TestOneBot_ACommandThatRunsGoesOnOverAStopAndIsNotRunAgain(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo once >> count; sleep 5; echo ended > end")
	b.wait("the command runs", func() bool { return b.file("count") != "" })

	b.stop()
	assert.Empty(t, b.file("end"))
	b.start()
	b.ready()

	assert.Equal(t, "done", b.said(1))
	assert.Equal(t, "ended\n", b.file("end"))
	assert.Equal(t, "once\n", b.file("count"))
}

func TestOneBot_ACoreThatWasKilledGoesOnAndDoesNothingTwice(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo once >> count; sleep 5; echo ended > end")
	b.wait("the command runs", func() bool { return b.file("count") != "" })
	cores := b.processes("adam-core")
	require.Len(t, cores, 1)

	require.NoError(t, syscall.Kill(cores[0], syscall.SIGKILL))

	assert.Equal(t, "done", b.said(1))
	assert.Equal(t, "ended\n", b.file("end"))
	assert.Equal(t, "once\n", b.file("count"))
}

func TestOneBot_ATaskStopsAtItsCostLimit(t *testing.T) {
	// One token costs a dollar and a task may cost a millionth of one, so the first answer reaches
	// the limit.
	b := scenario(t, func(spec map[string]any) {
		settings, _ := plugin(t, spec, "llm")["settings"].(map[string]any)
		settings["limits"] = map[string]any{"max_cost_microusd": 1}
		models, _ := settings["models"].([]any)
		model, _ := models[0].(map[string]any)
		model["price"] = map[string]any{"input": 1_000_000_000_000, "output": 1_000_000_000_000}
	})

	b.adam("say", name, "run echo ran > note")

	// The brain reports what is done and what is left, and asks the model for no more.
	assert.NotEqual(t, "done", b.said(1))
}

func TestOneBot_ACallerReadsWhyAnInputGotNoAnswer(t *testing.T) {
	b := scenario(t, nil)
	for i, test := range []struct {
		refused refusal
		cause   textv1beta2.Cause
	}{
		{refusal{401, `{"type":"authentication_error","message":"made up"}`}, textv1beta2.Cause_CAUSE_KEY_REFUSED},
		{refusal{402, `{"type":"billing_error","message":"made up"}`}, textv1beta2.Cause_CAUSE_BALANCE_EMPTY},
		{refusal{429, `{"type":"rate_limit_error","message":"made up","details":{"error_code":"enforced_spend_limit_reached"}}`}, textv1beta2.Cause_CAUSE_USAGE_LIMIT},
		{refusal{404, `{"type":"not_found_error","message":"made up"}`}, textv1beta2.Cause_CAUSE_OTHER},
	} {
		b.refusals <- test.refused

		b.adam("say", name, "hello")

		say := b.say(i + 1)
		assert.Equal(t, test.cause, say.GetCause())
		assert.NotContains(t, say.GetText(), "made up")
		assert.NotContains(t, say.GetText(), key)
	}

	// The next input is answered.
	b.adam("say", name, "hello")
	say := b.say(5)
	assert.Equal(t, "done", say.GetText())
	assert.Equal(t, textv1beta2.Cause_CAUSE_UNSPECIFIED, say.GetCause())
}

func TestOneBot_AForgottenConversationIsInNoFileAndTheNextKnowsNothingOfIt(t *testing.T) {
	b := scenario(t, nil)
	b.adam("say", name, "run echo marigold | tee note")
	assert.Equal(t, "done", b.said(1))
	b.adam("say", name, "run trap '' TERM; echo marigold > began; while echo marigold; do sleep 0.05; done")
	b.wait("the command runs", func() bool { return b.file("began") != "" })
	require.NotEmpty(t, b.holding("marigold"))

	assert.Equal(t, "demo has forgotten the conversation\n", b.adam("forget", name))

	assert.Empty(t, b.holding("marigold"))
	b.adam("say", name, "run echo next > next")
	assert.Equal(t, "done", b.said(1))
	assert.Equal(t, "next\n", b.file("next"))
	assert.NotContains(t, *b.asked.last.Load(), "marigold")
	assert.Equal(t, "marigold\n", b.file("note"), "the computer's files stay")
}

func TestOneBot_AToolOfAToolServerIsCalled(t *testing.T) {
	b := scenario(t, nil)
	b.registered("web/web")

	b.adam("say", name, countCall)

	assert.Equal(t, "done", b.said(1))
	assert.EqualValues(t, 1, b.calls.Load())
}
