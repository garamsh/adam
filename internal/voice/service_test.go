package voice_test

import (
	"bytes"
	"testing"
	"testing/synctest"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/voice"
	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	microphonev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/microphone/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	speakerv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/speaker/v1alpha1"
	textv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

const (
	done      = corev1.Outcome_OUTCOME_DONE
	cancelled = corev1.Outcome_OUTCOME_CANCELLED

	idle            = corev1.BrainActivity_BRAIN_ACTIVITY_IDLE
	working         = corev1.BrainActivity_BRAIN_ACTIVITY_WORKING
	waitingForModel = corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_MODEL
	waitingForDisk  = corev1.BrainActivity_BRAIN_ACTIVITY_WAITING_FOR_DISK
	stuck           = corev1.BrainActivity_BRAIN_ACTIVITY_STUCK
)

func TestWhatIsHeardGoesToTheModelAndItsAnswerToTheSpeaker(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		require.Equal(t, []voice.Setup{{Model: "m", Instructions: "Be kind.", MaxAnswerTokens: 1000}}, a.setups)
		talk := a.now(t)
		assert.Equal(t, idle, c.doing(t).GetActivity())

		c.hear(t, sound(1, 480))
		c.stream(t, microphoneNumber, "level", sound(1, 480))
		c.stream(t, speakerNumber, "sound", sound(1, 480))
		assert.Equal(t, []voice.Command{voice.Heard{Samples: sound(1, 480)}}, talk.told())

		talk.tell(voice.SpeechBegan{}, voice.SpeechEnded{}, voice.AnswerBegan{Answer: "a"})
		assert.Equal(t, working, c.doing(t).GetActivity())
		talk.tell(voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 6000)})
		require.Len(t, c.actions(), 1)
		play := c.actions()[0]
		content := &corev1.ActionContent{}
		require.NoError(t, proto.Unmarshal(play.GetContent(), content))
		arguments := &speakerv1.Play{}
		require.NoError(t, proto.Unmarshal(content.GetArguments(), arguments))
		assert.Equal(t, "sound.2", content.GetDevice())
		assert.Equal(t, "play", content.GetType())
		assert.Equal(t, uint32(voice.Rate), arguments.GetFormat().GetRate())
		assert.Equal(t, uint32(1), arguments.GetFormat().GetChannels())
		assert.Equal(t, "run", play.GetRunId())
		assert.Equal(t, uint64(speakerNumber), play.GetDeviceNumber())
		assert.Equal(t, uint64(7), play.GetEpoch())
		assert.Equal(t, "v-play1", play.GetRepeatKey())
		assert.Equal(t, []heardPiece{{0, 4800, sound(2, 4800), false}, {4800, 6000, sound(2, 1200), false}}, c.pieces(t, "v-play1"))

		talk.tell(voice.SoundEnded{Answer: "a", Item: "i"}, voice.AnswerEnded{Answer: "a"})
		pieces := c.pieces(t, "v-play1")
		assert.Equal(t, heardPiece{6000, 6000, nil, true}, pieces[len(pieces)-1])
		assert.Equal(t, working, c.doing(t).GetActivity(), "the speaker is not done")

		c.end("v-play1", done, 6000)
		assert.Equal(t, idle, c.doing(t).GetActivity())
		assert.Equal(t, []string{"v-play1"}, c.stateWrites()[0].GetSettledKeys())
		assert.Empty(t, talk.told(), "all of it was heard")
	})
}

func TestASpeakerGetsNoMoreAheadThanItTakes(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 3*maxAhead)})
		sent := func() uint64 {
			pieces := c.pieces(t, "v-play1")
			return pieces[len(pieces)-1].to
		}
		require.Equal(t, uint64(maxAhead), sent())

		c.reached("v-play1", 1200)
		assert.Equal(t, uint64(maxAhead+1200), sent())

		talk.tell(voice.SoundEnded{Answer: "a", Item: "i"}, voice.AnswerEnded{Answer: "a"})
		c.reached("v-play1", maxAhead)
		c.reached("v-play1", 2*maxAhead)
		pieces := c.pieces(t, "v-play1")
		assert.Equal(t, uint64(3*maxAhead), sent())
		var whole []byte
		for i, piece := range pieces {
			whole = append(whole, piece.samples...)
			assert.Equal(t, i == len(pieces)-1, piece.last)
		}
		assert.True(t, bytes.Equal(sound(2, 3*maxAhead), whole))
	})
}

func TestARefusedPieceGoesOutAgainWhenThereIsRoom(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 9600)})
		before := len(c.pieces(t, "v-play1"))

		c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_PieceRefused{PieceRefused: &pluginv1.PieceRefused{RepeatKey: "v-play1", Position: 4800}}})
		talk.tell(voice.SoundEnded{Answer: "a", Item: "i"})
		assert.Len(t, c.pieces(t, "v-play1"), before, "there is no room yet")

		c.reached("v-play1", 0)
		assert.Equal(t, heardPiece{4800, 9600, sound(2, 4800), true}, c.pieces(t, "v-play1")[before])
	})
}

func TestNewSpeechCutsTheAnswerOff(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Part: 1, Samples: sound(2, 12_000)})
		c.reached("v-play1", 1200)
		sent := len(c.pieces(t, "v-play1"))
		require.Empty(t, c.cancelled())

		talk.tell(voice.SpeechBegan{})
		assert.Equal(t, []string{"v-play1"}, c.cancelled())

		// The model has not stopped yet.
		talk.tell(voice.AnswerSound{Answer: "a", Item: "i", Part: 1, Samples: sound(2, 2400)}, voice.AnswerSound{Answer: "a", Item: "j", Samples: sound(2, 2400)},
			voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeStopped})
		c.reached("v-play1", 2400)
		assert.Len(t, c.pieces(t, "v-play1"), sent, "nothing goes out behind the cut-off")
		assert.Len(t, c.actions(), 1)
		assert.Equal(t, []voice.Command{voice.CutOff{Item: "j"}}, talk.told(), "it is not known yet how much was heard of the first")

		c.end("v-play1", cancelled, 2424)
		assert.Equal(t, []voice.Command{voice.CutOff{Item: "i", Part: 1, HeardMs: 101}}, talk.told())

		talk.tell(voice.SpeechEnded{}, voice.AnswerBegan{Answer: "b"}, voice.AnswerSound{Answer: "b", Item: "k", Samples: sound(3, 100)})
		assert.Equal(t, []heardPiece{{0, 100, sound(3, 100), false}}, c.pieces(t, "v-play2"))
	})
}

func TestSpeechCutsOffWhatStillPlaysOfAnAnswerThatIsOver(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 12_000)},
			voice.SoundEnded{Answer: "a", Item: "i"}, voice.AnswerEnded{Answer: "a"})

		talk.tell(voice.SpeechBegan{})
		assert.Equal(t, []string{"v-play1"}, c.cancelled())
		c.end("v-play1", cancelled, 0)
		assert.Equal(t, []voice.Command{voice.CutOff{Item: "i"}}, talk.told())
	})
}

func TestTextIsAnsweredAloud(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)

		c.say(9, "hello")
		assert.Equal(t, []voice.Command{voice.Said{Text: "Message from a person:\nhello"}, voice.Answer{}}, talk.told())
		assert.Equal(t, working, c.doing(t).GetActivity())

		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)}, voice.AnswerEnded{Answer: "a"})
		assert.Empty(t, c.finished(), "the answer has not been heard")
		c.end("v-play1", done, 10)
		assert.Equal(t, []uint64{9}, c.finished())
		assert.Equal(t, idle, c.doing(t).GetActivity())
		assert.Empty(t, talk.told())
	})
}

func TestTextNeedsNoMicrophone(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := beginWith(t, a, []*corev1.Device{speaker(t)})
		assert.Zero(t, a.tries(), "there is nothing to talk about")

		c.say(9, "hello")
		assert.Equal(t, []voice.Command{voice.Said{Text: "Message from a person:\nhello"}, voice.Answer{}}, a.now(t).told())
	})
}

func TestTextCutsAnAnswerOffAndTheModelHearsHowMuchWasHeardFirst(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 12_000)})

		c.say(9, "stop")
		assert.Equal(t, []string{"v-play1"}, c.cancelled())
		assert.Equal(t, []voice.Command{voice.StopAnswer{Answer: "a"}}, talk.told())
		talk.tell(voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeStopped})
		assert.Empty(t, talk.told())

		c.end("v-play1", cancelled, 2400)
		assert.Equal(t, []voice.Command{voice.CutOff{Item: "i", HeardMs: 100}, voice.Said{Text: "Message from a person:\nstop"}, voice.Answer{}}, talk.told())
	})
}

func TestTheModelHearsThatNobodyHeardAnAnswerWhoseSoundComesAfterItWasCutOff(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 2400)})
		c.say(9, "stop")
		c.end("v-play1", cancelled, 0)
		require.Contains(t, talk.told(), voice.CutOff{Item: "i"})

		late := voice.AnswerSound{Answer: "a", Item: "j", Samples: sound(2, 2400)}
		talk.tell(late, late, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 2400)})
		assert.Equal(t, []voice.Command{voice.CutOff{Item: "j"}}, talk.told(), "once for each, and not again for the one that played")
		assert.Len(t, c.actions(), 1)
	})
}

func TestAnAnswerThatTheModelGivesByItselfComesBeforeTheOneAskedFor(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		c.say(9, "hello")
		require.Len(t, talk.told(), 2)

		// It began before the question came.
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.Refused{Answer: true, Reason: "busy"}, voice.AnswerEnded{Answer: "a"})
		assert.Equal(t, []voice.Command{voice.Answer{}}, talk.told())
		assert.Empty(t, c.finished())
		talk.tell(voice.AnswerBegan{Answer: "b"}, voice.AnswerEnded{Answer: "b"})
		assert.Equal(t, []uint64{9}, c.finished())
	})
}

func TestTheModelIsAskedThreeTimesForAnAnswer(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		c.say(9, "hello")
		failed := voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeFailed, Reason: "server_error"}
		talk.tell(voice.AnswerBegan{Answer: "a"}, failed)
		require.Len(t, talk.told(), 2)
		assert.Equal(t, working, c.doing(t).GetActivity())

		time.Sleep(500 * time.Millisecond)
		synctest.Wait()
		assert.Equal(t, []voice.Command{voice.Answer{}}, talk.told())
		talk.tell(voice.Refused{Answer: true, Reason: "server_error"})
		time.Sleep(time.Second)
		synctest.Wait()
		assert.Equal(t, []voice.Command{voice.Answer{}}, talk.told())
		assert.Empty(t, c.finished())

		talk.tell(voice.AnswerBegan{Answer: "a"}, failed)
		assert.Equal(t, stuck, c.doing(t).GetActivity())
		assert.True(t, c.doing(t).GetNoWork())
		assert.Equal(t, "the model gives no answer: server_error", c.doing(t).GetMessage())
		assert.Equal(t, []uint64{9}, c.finished())
		time.Sleep(time.Minute)
		synctest.Wait()
		assert.Empty(t, talk.told())

		talk.tell(voice.AnswerBegan{Answer: "b"}, voice.AnswerEnded{Answer: "b"})
		assert.Equal(t, idle, c.doing(t).GetActivity(), "it answers again")

		talk.tell(voice.AnswerBegan{Answer: "a"}, failed, voice.AnswerBegan{Answer: "a"}, failed, voice.AnswerBegan{Answer: "b"}, voice.AnswerEnded{Answer: "b"},
			voice.AnswerBegan{Answer: "a"}, failed)
		assert.NotEqual(t, stuck, c.doing(t).GetActivity(), "an answer that came makes the next failure the first one again")
	})
}

func TestSpeechWhoseAnswerFailedIsAnsweredAgain(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		failed := voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeFailed}
		talk.tell(voice.SpeechBegan{}, voice.SpeechEnded{}, voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)}, failed)
		assert.Equal(t, []string{"v-play1"}, c.cancelled(), "it is not heard twice")
		c.end("v-play1", cancelled, 0)
		require.Equal(t, []voice.Command{voice.CutOff{Item: "i"}}, talk.told())

		time.Sleep(500 * time.Millisecond)
		synctest.Wait()
		assert.Equal(t, []voice.Command{voice.Answer{}}, talk.told())

		talk.tell(voice.AnswerBegan{Answer: "a"}, failed)
		close(talk.broken)
		time.Sleep(time.Minute)
		synctest.Wait()
		require.Equal(t, 2, a.tries())
		assert.Empty(t, a.now(t).told(), "the new conversation did not hear the question")
		assert.Equal(t, idle, c.doing(t).GetActivity())
	})
}

func TestAnAnswerThatTheModelStopsIsNotPlayedOn(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		a.now(t).tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)}, voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeStopped})
		assert.Equal(t, []string{"v-play1"}, c.cancelled())
	})
}

func TestNothingIsAnsweredWhileAPersonTalks(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.SpeechBegan{})

		c.say(9, "hello")
		assert.Equal(t, []voice.Command{voice.Said{Text: "Message from a person:\nhello"}}, talk.told())
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)})
		assert.Equal(t, []voice.Command{voice.StopAnswer{Answer: "a"}, voice.CutOff{Item: "i"}}, talk.told())
		assert.Empty(t, c.actions())

		talk.tell(voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeStopped}, voice.SpeechEnded{}, voice.AnswerBegan{Answer: "b"}, voice.AnswerEnded{Answer: "b"})
		assert.Equal(t, []uint64{9}, c.finished())
	})
}

func TestTextThatStopsAnAnswerIsAnsweredWhenTheModelHasStopped(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"})

		c.say(9, "stop")
		assert.Equal(t, []voice.Command{voice.StopAnswer{Answer: "a"}, voice.Said{Text: "Message from a person:\nstop"}}, talk.told())

		talk.tell(voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeStopped})
		assert.Equal(t, []voice.Command{voice.Answer{}}, talk.told())
	})
}

func TestAnAnswerIsToTheTextThatTheModelKnewWhenItBegan(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		c.say(8, "first")
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)}, voice.AnswerEnded{Answer: "a"}, voice.SpeechBegan{})
		require.Len(t, talk.told(), 2)

		// The model is not told of it before it knows how much was heard.
		c.say(9, "second")
		talk.tell(voice.SpeechEnded{}, voice.AnswerBegan{Answer: "b"})
		c.end("v-play1", cancelled, 0)
		assert.Equal(t, []uint64{8}, c.finished())
		assert.Equal(t, []voice.Command{voice.CutOff{Item: "i"}, voice.Said{Text: "Message from a person:\nsecond"}}, talk.told())

		talk.tell(voice.AnswerEnded{Answer: "b"})
		assert.Equal(t, []uint64{8}, c.finished())
		assert.Equal(t, []voice.Command{voice.Answer{}}, talk.told())
	})
}

func TestTheModelIsToldOfAttachmentsThatItCannotSee(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		c.input(&pluginv1.Input{Number: 9, What: &pluginv1.Input_Said{Said: &pluginv1.HostSaid{
			Source: "a person", Heard: &textv1.Heard{Text: "look", Attachments: []*textv1.Attachment{{}, {}}},
		}}})
		assert.Equal(t, voice.Said{Text: "Message from a person:\nlook\n(2 attached, which you cannot see.)"}, a.now(t).told()[0])
	})
}

func TestTextWithoutASpeakerWaitsForOne(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := beginWith(t, a, []*corev1.Device{microphone(t)})
		c.say(9, "hello")
		assert.Equal(t, stuck, c.doing(t).GetActivity())
		assert.Equal(t, "there is no speaker to answer with", c.doing(t).GetMessage())
		assert.False(t, c.doing(t).GetNoWork())

		c.devices(microphone(t), speaker(t))
		assert.Equal(t, []voice.Command{voice.Said{Text: "Message from a person:\nhello"}, voice.Answer{}}, a.now(t).told())
	})
}

func TestAHaltSilencesTheBrainUntilItIsOver(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		c.say(8, "hello")
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)})
		require.Len(t, talk.told(), 2)

		c.halt(3)
		assert.Equal(t, []uint64{3}, c.halts)
		assert.Equal(t, []string{"v-play1"}, c.cancelled())
		assert.Equal(t, []voice.Command{voice.StopAnswer{Answer: "a"}, voice.Forget{}}, talk.told())
		c.input(&pluginv1.Input{Number: 9, What: &pluginv1.Input_Halted{Halted: &pluginv1.BodyHalted{By: "a person"}}})
		assert.Equal(t, []uint64{8, 9}, c.finished())

		c.hear(t, sound(1, 10))
		assert.Empty(t, talk.told(), "a halted brain does not listen")
		c.end("v-play1", cancelled, 0)
		talk.tell(voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeStopped})
		require.Len(t, talk.told(), 1)
		talk.tell(voice.AnswerBegan{Answer: "b"}, voice.AnswerSound{Answer: "b", Item: "j", Samples: sound(3, 10)}, voice.AnswerEnded{Answer: "b", Outcome: voice.OutcomeStopped})
		assert.Equal(t, []voice.Command{voice.StopAnswer{Answer: "b"}, voice.CutOff{Item: "j"}}, talk.told())
		c.say(10, "are you there?")
		assert.Len(t, c.actions(), 1)
		assert.Empty(t, talk.told())

		c.release(4)
		assert.Equal(t, []uint64{3, 4}, c.halts)
		c.bodyState(false)
		c.hear(t, sound(1, 10))
		assert.Equal(t, []voice.Command{voice.Said{Text: "Message from a person:\nare you there?"}, voice.Answer{}, voice.Heard{Samples: sound(1, 10)}}, talk.told())
	})
}

func TestACancelStopsTheAnswerAndWhatWaits(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		c.say(8, "hello")
		require.Len(t, talk.told(), 2)

		// Before the answer begins.
		c.input(&pluginv1.Input{Number: 9, What: &pluginv1.Input_Cancel{Cancel: &pluginv1.HostCancel{}}})
		assert.Equal(t, []uint64{8, 9}, c.finished())
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)}, voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeStopped})
		assert.Equal(t, []voice.Command{voice.StopAnswer{Answer: "a"}, voice.CutOff{Item: "i"}}, talk.told())
		assert.Empty(t, c.actions())
		assert.Equal(t, idle, c.doing(t).GetActivity())
	})
}

func TestALostConversationGoesOnInAnother(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		c.say(9, "hello")
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)})
		a.mu.Lock()
		a.failures = []error{&voice.Failure{Reason: "the API cannot be reached"}}
		a.mu.Unlock()

		close(talk.broken)
		synctest.Wait()
		assert.True(t, talk.closed)
		assert.Equal(t, []string{"v-play1"}, c.cancelled())
		assert.Equal(t, waitingForModel, c.doing(t).GetActivity())
		c.end("v-play1", cancelled, 0)
		c.hear(t, sound(1, 10))

		time.Sleep(500 * time.Millisecond)
		synctest.Wait()
		require.Equal(t, 2, a.tries())
		assert.Equal(t, "the API cannot be reached", c.doing(t).GetMessage())
		time.Sleep(time.Second)
		synctest.Wait()
		require.Equal(t, 3, a.tries())
		talk = a.now(t)
		assert.Equal(t, []voice.Command{voice.Heard{Samples: sound(1, 10)}, voice.Said{Text: "Message from a person:\nhello"}, voice.Answer{}}, talk.told())
		assert.Equal(t, working, c.doing(t).GetActivity())
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerEnded{Answer: "a"})

		// A conversation that lasted makes the next failure the first one again.
		time.Sleep(time.Hour)
		close(talk.broken)
		time.Sleep(500 * time.Millisecond)
		synctest.Wait()
		require.Equal(t, 4, a.tries())
		assert.Empty(t, a.now(t).told(), "all of it was answered")
	})
}

func TestAnAnswerThatIsOverIsHeardToItsEndWhenTheConversationIsLost(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)}, voice.AnswerEnded{Answer: "a"})

		close(talk.broken)
		time.Sleep(time.Second)
		synctest.Wait()
		assert.Empty(t, c.cancelled())
		next := a.now(t)
		next.tell(voice.SpeechBegan{})
		require.Equal(t, []string{"v-play1"}, c.cancelled())
		c.end("v-play1", cancelled, 0)
		assert.Empty(t, next.told(), "the new conversation does not know the answer")
	})
}

func TestNoMoreThanFiveSecondsAreKeptForTheNextConversation(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{failures: []error{&voice.Failure{Reason: "the API cannot be reached"}}}
		c := begin(t, a)
		c.hear(t, sound(1, voice.Rate))
		c.hear(t, sound(2, 5*voice.Rate))

		time.Sleep(time.Second)
		synctest.Wait()
		told := a.now(t).told()
		require.Len(t, told, 1)
		assert.True(t, bytes.Equal(sound(2, 5*voice.Rate), told[0].(voice.Heard).Samples))
	})
}

func TestWhatWasHeardBeforeAHaltIsNotKeptForAfterIt(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{failures: []error{&voice.Failure{Reason: "the API cannot be reached"}}}
		c := begin(t, a)
		c.hear(t, sound(1, 10))
		c.halt(3)
		c.bodyState(false)
		time.Sleep(time.Second)
		synctest.Wait()
		assert.Empty(t, a.now(t).told())
	})
}

func TestARefusedKeyNeedsAPerson(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{failures: []error{&voice.Failure{Kind: voice.FailureNeedsPerson, Reason: "the API refused the key: status 401"}}}
		c := beginWith(t, a, []*corev1.Device{microphone(t), speaker(t)}, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_Input{Input: &pluginv1.Input{
			Number: 9, What: &pluginv1.Input_Said{Said: &pluginv1.HostSaid{}},
		}}})
		assert.Equal(t, stuck, c.doing(t).GetActivity())
		assert.True(t, c.doing(t).GetNoWork())
		assert.Equal(t, "the API refused the key: status 401", c.doing(t).GetMessage())
		assert.Equal(t, []uint64{9}, c.finished())

		time.Sleep(59 * time.Second)
		synctest.Wait()
		require.Equal(t, 1, a.tries())
		time.Sleep(time.Second)
		synctest.Wait()
		require.Equal(t, 2, a.tries())
		assert.Equal(t, idle, c.doing(t).GetActivity())
	})
}

func TestATimeThatPassesWhileTheBrainGoesOnIsNotMissed(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{failures: []error{&voice.Failure{Reason: "broken"}}}
		// The API may be called again after half a second, which passes in the report of the failure.
		c := &core{events: make(chan *plugin.Event), slow: 600 * time.Millisecond}
		beginOn(t, c, a, []*corev1.Device{microphone(t), speaker(t)})
		time.Sleep(time.Minute)
		synctest.Wait()
		assert.Equal(t, 2, a.tries())
	})
}

func TestAnAPIThatOwesAnAnswerAndSaysNothingIsCalledAnew(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		time.Sleep(time.Hour)
		synctest.Wait()
		require.Equal(t, 1, a.tries(), "a quiet room is no fault")

		c.say(9, "hello")
		time.Sleep(time.Minute + time.Second)
		synctest.Wait()
		require.Equal(t, 2, a.tries())
		assert.Equal(t, []voice.Command{voice.Said{Text: "Message from a person:\nhello"}, voice.Answer{}}, a.now(t).told())
	})
}

func TestAUseIsReportedWhenItIsWrittenDown(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		c.setDiskFull(true)
		a.now(t).tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerEnded{Answer: "a", Use: &voice.Use{Input: 5, CacheRead: 6, Output: 7}})
		assert.Equal(t, waitingForDisk, c.doing(t).GetActivity())
		assert.Empty(t, c.uses())

		c.setDiskFull(false)
		time.Sleep(time.Second)
		synctest.Wait()
		assert.Equal(t, idle, c.doing(t).GetActivity())
		writes := c.stateWrites()
		require.Len(t, writes, 2)
		assert.True(t, proto.Equal(writes[0], writes[1]), "it is the same write")
		assert.Equal(t, uint64(5), writes[1].GetRecord())
		require.Len(t, c.uses(), 1)
		use := &corev1.ModelUse{Model: "m", InputTokens: 5, CacheReadTokens: 6, OutputTokens: 7, Call: "v-5"}
		assert.True(t, proto.Equal(use, c.uses()[0].GetUse()), c.uses()[0].GetUse())

		// The report may have been lost with the process.
		data := writes[1].GetPart().GetData()
		again := begin(t, &api{},
			&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateRecord{StateRecord: &pluginv1.StateRecord{Number: 5, Part: &pluginv1.StatePart{Data: data[:3]}}}},
			&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateRecord{StateRecord: &pluginv1.StateRecord{Number: 5, Part: &pluginv1.StatePart{Data: data[3:], Last: true}}}})
		require.Len(t, again.uses(), 1)
		assert.True(t, proto.Equal(use, again.uses()[0].GetUse()))
	})
}

func TestAFullDiskSilencesTheBrain(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)})
		c.setDiskFull(true)
		c.end("earlier", done, 0)
		assert.Equal(t, []string{"v-play1"}, c.cancelled())
		assert.Equal(t, []voice.Command{voice.StopAnswer{Answer: "a"}, voice.Forget{}}, talk.told())
		c.hear(t, sound(1, 10))
		assert.Empty(t, talk.told())

		c.setDiskFull(false)
		time.Sleep(time.Second)
		synctest.Wait()
		c.hear(t, sound(1, 10))
		assert.Equal(t, []voice.Command{voice.Heard{Samples: sound(1, 10)}}, talk.told())
	})
}

func TestARefusedWriteThatIsNotForWantOfRoomEndsTheBrain(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		c := &core{events: make(chan *plugin.Event)}
		service, err := voice.NewService(c, &api{}, config())
		require.NoError(t, err)
		ended := make(chan error, 1)
		go func() { ended <- service.Run(t.Context()) }()

		c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateRefused{StateRefused: &pluginv1.StateRefused{Refusal: pluginv1.StateRefusal_STATE_REFUSAL_NUMBER, Reason: "why"}}})

		require.ErrorIs(t, <-ended, voice.ErrStateRefused)
	})
}

func TestASnapshotStandsForTheRecords(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		a.now(t).tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerEnded{Answer: "a", Use: &voice.Use{Output: 7}})
		for range 255 {
			c.end("earlier", done, 0)
		}
		writes := c.stateWrites()
		require.Len(t, writes, 257)
		assert.Equal(t, uint64(260), writes[255].GetRecord())
		snapshot := writes[256]
		assert.Equal(t, uint64(260), snapshot.GetSnapshotUpTo())
		c.end("earlier", done, 0)
		assert.Equal(t, uint64(261), c.stateWrites()[257].GetRecord())

		again := begin(t, &api{}, &pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_StateSnapshot{StateSnapshot: &pluginv1.StateSnapshot{LastRecord: 260, Part: snapshot.GetPart()}}})
		require.Len(t, again.uses(), 1)
		assert.Equal(t, "v-5", again.uses()[0].GetUse().GetCall())
	})
}

func TestAPlayThatFailsEndsTheAnswer(t *testing.T) {
	t.Parallel()
	settled := map[string]bool{"ended": true, "not started": true}
	for name, fail := range map[string]func(c *core){
		"ended": func(c *core) { c.end("v-play1", corev1.Outcome_OUTCOME_FAILED, 0) },
		"refused": func(c *core) {
			c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionRefused{ActionRefused: &pluginv1.ActionRefused{RepeatKey: "v-play1", Refusal: pluginv1.Refusal_REFUSAL_AWAY}}})
		},
		"not started": func(c *core) {
			c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionState{ActionState: &pluginv1.ActionState{RepeatKey: "v-play1", State: &pluginv1.ActionState_NotStarted{NotStarted: &pluginv1.NotStarted{}}}}})
		},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			synctest.Test(t, func(t *testing.T) {
				a := &api{}
				c := begin(t, a)
				talk := a.now(t)
				talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)})

				fail(c)
				assert.Equal(t, []voice.Command{voice.CutOff{Item: "i"}, voice.StopAnswer{Answer: "a"}}, talk.told())
				talk.tell(voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 10)}, voice.AnswerEnded{Answer: "a", Outcome: voice.OutcomeStopped})
				assert.Len(t, c.actions(), 1)
				assert.Equal(t, idle, c.doing(t).GetActivity())
				assert.Equal(t, settled[name], len(c.stateWrites()) > 0, "the core keeps only a key that it took")
			})
		})
	}
}

func TestTheModelHearsOfWhatWasPlayedLastWhenTheEndDoesNotSay(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		talk := a.now(t)
		talk.tell(voice.AnswerBegan{Answer: "a"}, voice.AnswerSound{Answer: "a", Item: "i", Samples: sound(2, 12_000)}, voice.AnswerEnded{Answer: "a"})
		c.reached("v-play1", 2400)

		c.tell(&pluginv1.CoreToPlugin{Message: &pluginv1.CoreToPlugin_ActionState{ActionState: &pluginv1.ActionState{
			RepeatKey: "v-play1", State: &pluginv1.ActionState_Ended{Ended: &corev1.End{Outcome: corev1.Outcome_OUTCOME_UNCERTAIN}},
		}}})

		assert.Equal(t, []voice.Command{voice.CutOff{Item: "i", HeardMs: 100}}, talk.told())
		assert.Equal(t, []string{"v-play1"}, c.stateWrites()[0].GetSettledKeys())
	})
}

func TestSoundOfAnotherShapeIsNotUsed(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		fast := device(t, microphoneNumber, voice.MicrophoneKind, &microphonev1.Values{Format: &microphonev1.Format{Rate: 48_000, Channels: 1}})
		wide := device(t, speakerNumber, voice.SpeakerKind, &speakerv1.Values{Formats: []*speakerv1.Format{{Rate: voice.Rate, Channels: 2}}})
		c := beginWith(t, a, []*corev1.Device{microphone(t), wide})
		assert.Equal(t, stuck, c.doing(t).GetActivity())
		assert.Equal(t, "the speaker sound.2 does not play one channel at 24000 Hz", c.doing(t).GetMessage())

		c.devices(fast, speaker(t))
		assert.Equal(t, "the microphone sound.1 does not hear in one channel at 24000 Hz", c.doing(t).GetMessage())
		assert.Zero(t, a.tries())

		c.devices(microphone(t), speaker(t))
		assert.Equal(t, idle, c.doing(t).GetActivity())
		assert.Equal(t, 1, a.tries())
	})
}

func TestAMicrophoneThatGoesAwayEndsWhatIsHeard(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		a := &api{}
		c := begin(t, a)
		a.now(t).tell(voice.SpeechBegan{})
		require.Equal(t, working, c.doing(t).GetActivity())

		c.devices(speaker(t))
		assert.Equal(t, []voice.Command{voice.Forget{}}, a.now(t).told())
		assert.Equal(t, idle, c.doing(t).GetActivity())
	})
}

func TestWhatPlaysStillLongAfterItsAnswerIsStopped(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		c := begin(t, &api{})
		c.input(&pluginv1.Input{Number: 9, What: &pluginv1.Input_LateAnswer{LateAnswer: &pluginv1.LateAnswer{RepeatKey: "earlier", Answer: &pluginv1.LateAnswer_Running{Running: &pluginv1.Running{}}}}})
		assert.Equal(t, []string{"earlier"}, c.cancelled())
		assert.Equal(t, []uint64{9}, c.finished())
	})
}

func TestNewServiceRefusesWhatItCannotKeep(t *testing.T) {
	t.Parallel()
	for name, limits := range map[string]*pluginv1.TaskLimits{
		"steps": {MaxSteps: 1}, "cost": {MaxCostMicrousd: 1}, "time": {MaxTimeMs: 1},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			c := config()
			c.Settings.Limits = limits
			_, err := voice.NewService(nil, nil, c)
			require.ErrorIs(t, err, voice.ErrLimit)
		})
	}
	c := config()
	c.Provider = "nobody"
	_, err := voice.NewService(nil, nil, c)
	require.ErrorIs(t, err, voice.ErrModelNotListed)
}
