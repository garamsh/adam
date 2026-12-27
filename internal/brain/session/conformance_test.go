//go:build linux

package session_test

import (
	"testing"

	"github.com/garamsh/adam/internal/brain/anthropic"
	"github.com/garamsh/adam/internal/brain/session"
	"github.com/garamsh/adam/pkg/sdk/conformance"
)

// asSuiteSubject makes a process of this test binary the brain that the suite looks at.
const asSuiteSubject = "as-suite-subject"

func TestRunPassesTheSuiteOfABrain(t *testing.T) {
	t.Parallel()
	conformance.Run(t, "brain", conformance.Subject{
		Arguments: []string{asSuiteSubject},
		// The suite says where its fake model is.
		Settings: map[string]string{"base_url": "{model}"},
	})
}

// suiteSubject is all that the command does.
func suiteSubject() error {
	return session.Main("test", session.Model{Provider: anthropic.Provider, New: anthropic.NewProvider})
}
