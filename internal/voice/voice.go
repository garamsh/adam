// Package voice is the brain that talks: it carries the sound of a microphone to a model that hears
// and speaks, and what the model says to a speaker. New speech cuts an answer off, and the model is
// told how much of the answer was heard.
package voice

import (
	"errors"
	"log/slog"
	"time"

	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// Rate is the samples of one second, for hearing and for speaking. The sound is signed 16 bits,
// little-endian, one channel.
const Rate = 24_000

var (
	// ErrModelNotListed is returned when the spec lists no model of the provider.
	ErrModelNotListed = errors.New("the spec does not list a model of the brain's provider")
	// ErrLimit is returned for a limit of a task: a conversation has no task that could reach it.
	ErrLimit = errors.New("a brain that talks has no tasks and keeps no limit of one")
	// ErrDamagedLog is returned for a state that this brain did not write.
	ErrDamagedLog = errors.New("the log is damaged")
	// ErrStateRefused is returned when the core refuses a write for a fault of the brain.
	ErrStateRefused = errors.New("the core refused a write to the state")
)

// Config is what the brain is started with.
type Config struct {
	// Settings are the spec's part for the brain.
	Settings *pluginv1.BrainSettings
	// Provider is the provider of models that the brain was built with.
	Provider string
	// RunID is the run of the core, from its Welcome.
	RunID string
	// NewID returns text of `[a-z0-9]`, at most 26 bytes, that no key of an action had before.
	NewID func() string
	// Jitter returns a number in [0, 1) for the random part of a wait.
	Jitter func() float64
	// Log takes what the API refused.
	Log *slog.Logger
}

const (
	bytesPerSample = 2
	// pieceSamples is the most that goes out in one piece: 200 ms.
	pieceSamples = Rate / 5
	// heldBytes is how much of what is heard while the API is called is kept for it: 5 s.
	heldBytes = 5 * Rate * bytesPerSample
	// startWithin is how long an answer may take to reach the speaker's connection.
	startWithin = 10 * time.Second
	// silence is how long the API may say nothing while it owes an answer or gives one.
	silence = time.Minute
	// commandsWaiting is how many commands may wait for a connection that takes none.
	commandsWaiting = 1024

	firstRetry   = 500 * time.Millisecond
	longestRetry = time.Minute
	answerTries  = 3
	// snapshotEvery is after how many records a snapshot stands for them.
	snapshotEvery = 256
)
