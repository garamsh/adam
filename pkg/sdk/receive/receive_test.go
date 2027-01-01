package receive_test

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"os"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/dynamicpb"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/kind"
	"github.com/garamsh/adam/pkg/sdk/receive"
)

type testCase struct {
	Name          string
	Kind          string
	Type          string
	Arguments     json.RawMessage
	Extra         string
	Repeat        int
	ContentExtra  string `json:"content_extra"`
	RunID         string `json:"run_id"`
	DeviceNumber  uint64 `json:"device_number"`
	Device        string
	Epoch         uint64
	Halted        uint64
	Released      uint64
	ReleasedEarly uint64 `json:"released_early"`
	ExpiresNs     int64  `json:"expires_ns"`
	Observation   uint64
	// Seen holds the first and the last event that hold, of the device SeenOn.
	Seen      []uint64
	SeenOn    uint64 `json:"seen_on"`
	Taken     bool
	RepeatKey string `json:"repeat_key"`
	Sending   uint32
	Want      string
}

// UnmarshalJSON fills in what a case leaves out, as testdata/README.md says.
func (c *testCase) UnmarshalJSON(data []byte) error {
	type plain testCase
	p := plain{RunID: "run", DeviceNumber: 1, Device: "desk.device", Epoch: 5, ExpiresNs: 2000, RepeatKey: "k-1", Sending: 1, Repeat: 1, SeenOn: 1}
	if err := json.Unmarshal(data, &p); err != nil {
		return err
	}
	*c = testCase(p)
	return nil
}

func TestCheck_DecidesAsTheFileSays(t *testing.T) {
	kinds, err := kind.Common()
	require.NoError(t, err)
	data, err := os.ReadFile("testdata/arm.binpb")
	require.NoError(t, err)
	arm, err := kind.Parse(data)
	require.NoError(t, err)
	kinds[arm.Version.GetName()] = arm

	data, err = os.ReadFile("testdata/cases.json")
	require.NoError(t, err)
	var cases []testCase
	require.NoError(t, json.Unmarshal(data, &cases))
	require.NotEmpty(t, cases)

	for _, tt := range cases {
		t.Run(tt.Name, func(t *testing.T) {
			k := kinds[tt.Kind]
			require.NotNil(t, k)
			var arguments []byte
			if action, ok := k.Actions[tt.Type]; ok {
				message := dynamicpb.NewMessage(action.Arguments)
				require.NoError(t, protojson.Unmarshal(tt.Arguments, message))
				arguments, err = proto.Marshal(message)
				require.NoError(t, err)
			}
			extra, err := hex.DecodeString(tt.Extra)
			require.NoError(t, err)
			content, err := proto.Marshal(&corev1alpha1.ActionContent{
				Device: tt.Device, Type: tt.Type, Arguments: append(arguments, bytes.Repeat(extra, tt.Repeat)...), Observation: tt.Observation,
			})
			require.NoError(t, err)

			extra, err = hex.DecodeString(tt.ContentExtra)
			require.NoError(t, err)
			content = append(content, extra...)

			r := receive.New("run")
			r.Release(&pluginv1alpha1.Release{DeviceNumbers: []uint64{1}, Epoch: tt.ReleasedEarly})
			r.Add(1, "desk.device", k, 5)
			r.Add(3, "desk.screen", k, 5)
			r.SeenOn(1, tt.SeenOn)
			if len(tt.Seen) == 2 {
				r.Holds(tt.SeenOn, tt.Seen[0], tt.Seen[1])
			}
			if tt.Taken {
				r.Taken(1)
			}
			r.Halt(tt.Halted)
			r.Release(&pluginv1alpha1.Release{DeviceNumbers: []uint64{1}, Epoch: tt.Released})
			action, report := r.Check(&pluginv1alpha1.Act{Content: content, Envelope: &pluginv1alpha1.Envelope{
				RunId: tt.RunID, DeviceNumber: tt.DeviceNumber, Epoch: tt.Epoch, ExpiresNs: tt.ExpiresNs,
				RepeatKey: tt.RepeatKey, Sending: tt.Sending,
			}}, 1000)
			assert.Equal(t, tt.Want, decision(action, report))
			if report != nil {
				assert.Equal(t, tt.RepeatKey, report.GetRepeatKey())
				assert.Equal(t, tt.Sending, report.GetSending())
			}
		})
	}
}

func decision(action *receive.Action, report *pluginv1alpha1.ActionReport) string {
	type pair struct {
		outcome corev1alpha1.Outcome
		reason  corev1alpha1.EndReason
	}
	names := map[pair]string{
		{corev1alpha1.Outcome_OUTCOME_EXPIRED, 0}:                                        "expired",
		{corev1alpha1.Outcome_OUTCOME_GONE, 0}:                                           "gone",
		{corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_INVALID}: "invalid",
		{corev1alpha1.Outcome_OUTCOME_CANCELLED, corev1alpha1.EndReason_END_REASON_HALT}: "halted",
		{corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_STALE}:   "stale",
		{corev1alpha1.Outcome_OUTCOME_FAILED, corev1alpha1.EndReason_END_REASON_TAKEN}:   "a person's",
	}
	switch {
	case action != nil:
		return "taken"
	case report.GetNotStarted() != nil:
		return "not started"
	default:
		return names[pair{report.GetEnded().GetOutcome(), report.GetEnded().GetReason()}]
	}
}
