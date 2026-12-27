package brain

import (
	"errors"
	"time"

	pluginv1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

var (
	// ErrModelNotListed is returned for a model that the spec does not list. No request is made.
	ErrModelNotListed = errors.New("the spec does not list the model")
	// ErrModelNotPriced is returned where the spec limits the cost and gives the model no price: the
	// limit would never be reached. No request is made.
	ErrModelNotPriced = errors.New("the spec limits the cost and gives the model no price")
	// ErrGatewayRefused is returned by the connection to a model's API when the box's gateway does not
	// let it be made.
	ErrGatewayRefused = errors.New("the box's gateway refused the address")
	// ErrDamagedLog is returned for a log that is damaged before its last record.
	ErrDamagedLog = errors.New("the log is damaged")
	// ErrStateRefused is returned when the core refuses a write for a fault of the brain.
	ErrStateRefused = errors.New("the core refused a write to the state")
)

// Config is what the brain is started with.
type Config struct {
	// Settings are the spec's part for the brain.
	Settings *pluginv1.BrainSettings
	// Provider is the model provider that the brain was built with.
	Provider string
	// RunID is the run of the core, from its Welcome.
	RunID string
	// Jitter returns a number in [0, 1) for the random part of a wait.
	Jitter func() float64
}

// The first values of brain.md. They are changed on the practice tasks of the comparison only.
const (
	defaultCommandWait = 120 * time.Second
	maxCommandWait     = 10 * time.Minute
	defaultMaxCommand  = 2 * time.Hour

	wholeResultChars = 10_000
	resultHeadChars  = 4_000
	resultTailChars  = 6_000
	readChars        = 30_000

	summaryPercent    = 80
	keptTokens        = 20_000
	keptInputTokens   = 20_000
	charsPerToken     = 4
	minimumSummaryCut = 10

	allToolsLimit = 20
	foundTools    = 5

	firstRetry      = 500 * time.Millisecond
	longestRetry    = 60 * time.Second
	patientTries    = 10
	patientRetry    = 5 * time.Minute
	streamSilence   = 5 * time.Minute
	cutOffLimit     = 3
	emptyLimit      = 3
	unreadableLimit = 3
	badCallLimit    = 3
	sameCallWarn    = 4
	sameCallLimit   = 8
	failedEditLimit = 3
	deathLimit      = 5
)
