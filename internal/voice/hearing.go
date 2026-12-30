package voice

import (
	"fmt"

	"google.golang.org/protobuf/proto"

	corev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	microphonev1 "github.com/garamsh/adam/pkg/sdk/contract/adam/microphone/v1alpha1"
	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	speakerv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/speaker/v1alpha1"
)

// The kinds that the brain can use.
const (
	MicrophoneKind = "adam.garam.sh/microphone/v1alpha1"
	SpeakerKind    = "adam.garam.sh/speaker/v1alpha1"
)

const soundStream = "sound"

// saidInput is an input in text that has not been answered.
type saidInput struct {
	number uint64
	text   string
	// put says that the model of this conversation knows it.
	put bool
	// answer is the answer to it.
	answer *answer
}

// onDevices takes the first microphone and the first speaker that have the sound of the API.
func (s *service) onDevices(devices []*corev1.Device) error {
	before := s.microphone.GetNumber()
	s.microphone, s.speaker, s.unfit = nil, nil, ""
	var unfitMicrophone, unfitSpeaker string
	for _, device := range devices {
		switch device.GetKind().GetName() {
		case MicrophoneKind:
			values := &microphonev1.Values{}
			if err := proto.Unmarshal(device.GetValues(), values); err != nil {
				return fmt.Errorf("read the values of %s: %w", device.GetName(), err)
			}
			if format := values.GetFormat(); format.GetRate() != Rate || format.GetChannels() != 1 {
				unfitMicrophone = fmt.Sprintf("the microphone %s does not hear in one channel at %d Hz", device.GetName(), Rate)
			} else if s.microphone == nil {
				s.microphone = device
			}
		case SpeakerKind:
			values := &speakerv1.Values{}
			if err := proto.Unmarshal(device.GetValues(), values); err != nil {
				return fmt.Errorf("read the values of %s: %w", device.GetName(), err)
			}
			if !plays(values) {
				unfitSpeaker = fmt.Sprintf("the speaker %s does not play one channel at %d Hz", device.GetName(), Rate)
			} else if s.speaker == nil {
				s.speaker = device
			}
		}
	}
	if s.speaker == nil && unfitSpeaker != "" {
		s.unfit = unfitSpeaker
	} else if s.microphone == nil {
		s.unfit = unfitMicrophone
	}
	if s.speaking && (s.speaker == nil || s.microphone.GetNumber() != before) {
		// The API will not hear the end of what it hears now.
		s.speaking = false
		return s.tell(Forget{})
	}
	return nil
}

func plays(values *speakerv1.Values) bool {
	for _, format := range values.GetFormats() {
		if format.GetRate() == Rate && format.GetChannels() == 1 {
			return true
		}
	}
	return false
}

// onStream passes on what the microphone hears.
func (s *service) onStream(event *corev1.StreamEvent) error {
	if s.microphone == nil || event.GetDeviceNumber() != s.microphone.GetNumber() || event.GetStream() != soundStream || !s.wantsCall() {
		return nil
	}
	sound := &microphonev1.Sound{}
	if err := proto.Unmarshal(event.GetData(), sound); err != nil {
		return fmt.Errorf("read the sound of %s: %w", s.microphone.GetName(), err)
	}
	if s.talking() {
		return s.tell(Heard{Samples: sound.GetSamples()})
	}
	s.held = append(s.held, sound.GetSamples()...)
	s.held = s.held[max(0, len(s.held)-heldBytes):]
	return nil
}

func (s *service) onInput(input *pluginv1.Input) error {
	switch what := input.GetWhat().(type) {
	case *pluginv1.Input_Said:
		text := fmt.Sprintf("Message from %s:\n%s", what.Said.GetSource(), what.Said.GetHeard().GetText())
		if files := len(what.Said.GetHeard().GetAttachments()); files > 0 {
			text += fmt.Sprintf("\n(%d attached, which you cannot see.)", files)
		}
		s.said = append(s.said, &saidInput{number: input.GetNumber(), text: text})
		// What is said in text cuts an answer off as speech does.
		return s.stopAnswering()
	case *pluginv1.Input_Cancel, *pluginv1.Input_Halted:
		s.dropWork()
		s.log.finished = append(s.log.finished, input.GetNumber())
		return s.stopAnswering()
	case *pluginv1.Input_LateAnswer:
		s.log.finished = append(s.log.finished, input.GetNumber())
		if what.LateAnswer.GetRunning() != nil {
			// The sound of an answer that is long over.
			return s.cancel(what.LateAnswer.GetRepeatKey())
		}
	}
	return nil
}

// dropWork lets go of all that waits for an answer.
func (s *service) dropWork() {
	for _, said := range s.said {
		s.log.finished = append(s.log.finished, said.number)
	}
	s.said, s.again, s.tries = nil, false, 0
}

// giveUp lets go of all that waits for an answer, for a reason that a person has to look at.
func (s *service) giveUp(reason string) {
	s.dropWork()
	s.trouble = reason
}

// fallSilent stops all that is said and forgets what was heard.
func (s *service) fallSilent() error {
	s.held, s.speaking = nil, false
	if err := s.stopAnswering(); err != nil {
		return err
	}
	return s.tell(Forget{})
}
