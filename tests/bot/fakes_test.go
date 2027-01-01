//go:build linux

package bot_test

import (
	"bytes"
	"fmt"
	"io"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"sync/atomic"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/tests/reach"
)

const noCA = "blocked: " + reach.Authority + " names no authority that this machine trusts, so no brain in a box can ask the fake model"

// addresses are where a box's gateway reaches the fakes, each `<address>:<port>`.
type addresses struct{ model, tools string }

// refusal is an answer of the model's API that is an error.
type refusal struct {
	status int
	// body is the value of `error`, as JSON.
	body string
}

// refusing passes requests on to the model that listens at 127.0.0.1, and answers one request for an
// answer with each refusal that it is given.
func refusing(model string, refusals <-chan refusal) http.Handler {
	pass := httputil.NewSingleHostReverseProxy(&url.URL{Scheme: "http", Host: model})
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/messages" {
			select {
			case refused := <-refusals:
				w.Header().Set("Content-Type", "application/json")
				w.WriteHeader(refused.status)
				fmt.Fprintf(w, `{"type":"error","error":%s}`, refused.body)
				return
			default:
			}
		}
		pass.ServeHTTP(w, r)
	})
}

// asked keeps the body of the last request for an answer that went through a handler.
type asked struct{ last atomic.Pointer[string] }

func (a *asked) of(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/messages" {
			body, err := io.ReadAll(r.Body)
			if err != nil {
				http.Error(w, err.Error(), http.StatusBadRequest)
				return
			}
			text := string(body)
			a.last.Store(&text)
			r.Body = io.NopCloser(bytes.NewReader(body))
		}
		next.ServeHTTP(w, r)
	})
}

// openFakes serves the model and the tool server where a gateway reaches them.
func openFakes(t *testing.T, model, tools http.Handler) addresses {
	t.Helper()
	return addresses{
		model: reach.Open(t, model),
		tools: reach.Open(t, tools),
	}
}

// The scenarios would skip or time out for want of the way to the model; this says which part is not
// there. The client trusts what the machine trusts, as the brain in its box does.
func TestOneBot_TheFakesAnswerAtAnAddressThatAGatewayOpens(t *testing.T) {
	if os.Getenv(reach.Authority) == "" {
		t.Skip(noCA)
	}
	at := openFakes(t, refusing(fakeModel(t), nil), toolServer(t, &atomic.Int32{}))
	client := &http.Client{Timeout: within, Transport: &http.Transport{}}
	for _, address := range []string{at.model, at.tools} {
		response, err := client.Get("https://" + address + "/")
		require.NoError(t, err)
		assert.NoError(t, response.Body.Close())
	}
}
