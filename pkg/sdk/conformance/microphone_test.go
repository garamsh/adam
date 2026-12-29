//go:build unix

package conformance_test

import (
	"os"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/pkg/sdk/conformance"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	microphonev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/microphone/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

const (
	microphoneKind = "adam.garam.sh/microphone/v1alpha1"
	hearTick       = 20 * time.Millisecond
	hearRate       = 16_000
)

// A microphone written in Go passes the suite that the fake one in Rust passes.
func TestRun_AMicrophoneInGoPassesTheSuiteOfItsKind(t *testing.T) {
	conformance.Run(t, "microphone", conformance.Subject{
		Arguments: []string{"plugin", "microphone"},
		Settings:  map[string]string{"sound": "{folder}/sound"},
	})
}

// microphone hears the samples of a file, once, and silence after them.
type microphone struct {
	session *plugin.Session
	sound   []byte
	// number is 0 until its device is registered.
	number  uint64
	since   time.Time
	sinceNs int64
	samples uint64
	pieces  uint64
}

func runMicrophone() error {
	session, info, err := openPlugin(microphoneKind)
	if err != nil {
		return err
	}
	defer session.Close()
	sound, err := os.ReadFile(info.GetSettings().GetFields()["sound"].GetStringValue())
	if err != nil {
		return err
	}
	values, err := proto.Marshal(&microphonev1alpha1.Values{Format: &microphonev1alpha1.Format{Rate: hearRate, Channels: 1}})
	if err != nil {
		return err
	}
	err = session.Register(&pluginv1alpha1.RegisterUnit{
		Unit:    info.GetPlugin(),
		Reach:   pluginv1alpha1.Reach_REACH_ELSEWHERE,
		Devices: []*pluginv1alpha1.DeviceOffer{{Name: info.GetPlugin() + ".microphone", Kind: session.Kind(microphoneKind), Values: values}},
	})
	if err != nil {
		return err
	}
	m := &microphone{session: session, sound: sound}
	return onEvents(session, hearTick, m.on, m.hear)
}

func (m *microphone) on(event *plugin.Event) error {
	switch {
	case event.Halt != nil:
		return m.session.HaltDone(event.Halt.GetEpoch())
	case event.Release != nil:
		return m.session.HaltDone(event.Release.GetEpoch())
	}
	if registered := event.Message.GetUnitRegistered(); registered != nil {
		m.number, m.since, m.sinceNs = registered.GetDeviceNumbers()[0], time.Now(), m.session.NowNs()
		return nil
	}
	return answerForgetful(m.session, event.Message)
}

// hear tells what was heard since the piece before, once it is 10 ms long.
func (m *microphone) hear() error {
	if m.number == 0 {
		return nil
	}
	count := min(uint64(time.Since(m.since).Microseconds())*hearRate/1_000_000-m.samples, hearRate/10)
	if count < hearRate/100 {
		return nil
	}
	samples := make([]byte, 2*count)
	if from := 2 * m.samples; from < uint64(len(m.sound)) {
		copy(samples, m.sound[from:])
	}
	data, err := proto.Marshal(&microphonev1alpha1.Sound{Position: m.samples, Samples: samples})
	if err != nil {
		return err
	}
	m.pieces++
	piece := &pluginv1alpha1.StreamPiece{Event: &corev1alpha1.StreamEvent{
		DeviceNumber: m.number, Stream: "sound", Sequence: m.pieces, Data: data,
		HappenedNs: m.sinceNs + int64(m.samples*1_000_000/hearRate)*1000,
	}}
	m.samples += count
	return m.session.Send(&pluginv1alpha1.PluginToCore{Message: &pluginv1alpha1.PluginToCore_StreamPiece{StreamPiece: piece}})
}
