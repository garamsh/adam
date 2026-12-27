//go:build linux

package session_test

import (
	"context"
	"net/http"
	"os"
	"os/signal"
	"syscall"
	"testing"

	"github.com/garamsh/adam/internal/brain"
	"github.com/garamsh/adam/internal/brain/anthropic"
	"github.com/garamsh/adam/internal/brain/session"
	"github.com/garamsh/adam/pkg/sdk/conformance"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// asSuiteSubject makes a process of this test binary the brain that the suite looks at.
const asSuiteSubject = "as-suite-subject"

// baseURL is the setting with which the suite tells that brain where its model is.
const baseURL = "base_url"

func TestRunPassesTheSuiteOfABrain(t *testing.T) {
	t.Parallel()
	conformance.Run(t, "brain", conformance.Subject{
		Arguments: []string{asSuiteSubject},
		Settings:  map[string]string{baseURL: "{model}"},
	})
}

// suiteSubject is what the command does, but for the URL of the model: the suite's fake one, which the
// setting names.
func suiteSubject() error {
	// Before the key is read.
	if err := session.ForbidDumps(); err != nil {
		return err
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	in, err := plugin.Inherit()
	if err != nil {
		return err
	}
	url := in.Info.GetSettings().GetFields()[baseURL].GetStringValue()
	err = session.Run(ctx, in, "test", session.Model{
		Provider: anthropic.Provider,
		New: func(key string, client *http.Client) brain.Provider {
			return anthropic.NewProvider(key, client, url)
		},
	})
	if ctx.Err() != nil {
		return nil
	}
	return err
}
