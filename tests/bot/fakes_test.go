//go:build linux

package bot_test

import (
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

// openFakes serves the model that listens at 127.0.0.1 and the tool server where a gateway reaches them.
func openFakes(t *testing.T, model string, tools http.Handler) addresses {
	t.Helper()
	return addresses{
		model: reach.Open(t, httputil.NewSingleHostReverseProxy(&url.URL{Scheme: "http", Host: model})),
		tools: reach.Open(t, tools),
	}
}

// The scenarios would skip or time out for want of the way to the model; this says which part is not
// there. The client trusts what the machine trusts, as the brain in its box does.
func TestOneBot_TheFakesAnswerAtAnAddressThatAGatewayOpens(t *testing.T) {
	if os.Getenv(reach.Authority) == "" {
		t.Skip(noCA)
	}
	at := openFakes(t, fakeModel(t), toolServer(t, &atomic.Int32{}))
	client := &http.Client{Timeout: within, Transport: &http.Transport{}}
	for _, address := range []string{at.model, at.tools} {
		response, err := client.Get("https://" + address + "/")
		require.NoError(t, err)
		assert.NoError(t, response.Body.Close())
	}
}
