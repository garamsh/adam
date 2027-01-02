package sluice_test

import (
	"crypto/ecdh"
	"crypto/rand"
	"encoding/json"
	"os"
	"testing"

	"github.com/garamsh/sluice/sealed"
	"github.com/stretchr/testify/require"
)

// The vectors that hold the seal of run/sluice to that of sluice's library. They are kept with the
// Rust crate, which goes on when this package is gone.
const vectorsFile = "../../../run/sluice/tests/vectors.json"

type vectorApp struct {
	AppID          int64  `json:"appId"`
	InstallationID int64  `json:"installationId"`
	API            string `json:"api,omitempty"`
}

type vectorRefresh struct {
	TokenURL   string `json:"tokenUrl"`
	ClientID   string `json:"clientId"`
	ClientAuth string `json:"clientAuth"`
	Scope      string `json:"scope,omitempty"`
}

type vectorModel struct {
	Provider      string   `json:"provider"`
	BasePath      string   `json:"basePath,omitempty"`
	KeyHeader     string   `json:"keyHeader,omitempty"`
	RemoteTools   string   `json:"remoteTools,omitempty"`
	AllowedModels []string `json:"allowedModels"`
}

type vectorFields struct {
	Caller       string         `json:"caller"`
	Name         string         `json:"name"`
	Hosts        []string       `json:"hosts"`
	PathPrefix   string         `json:"pathPrefix,omitempty"`
	Body         bool           `json:"body,omitempty"`
	Query        bool           `json:"query,omitempty"`
	Provider     string         `json:"provider,omitempty"`
	GitHubApp    *vectorApp     `json:"githubApp,omitempty"`
	OAuthRefresh *vectorRefresh `json:"oauthRefresh,omitempty"`
	LLM          *vectorModel   `json:"llm,omitempty"`
}

func (f vectorFields) sealed() sealed.Fields {
	out := sealed.Fields{Caller: f.Caller, Name: f.Name, Hosts: f.Hosts, PathPrefix: f.PathPrefix, Body: f.Body, Query: f.Query, Provider: f.Provider}
	if a := f.GitHubApp; a != nil {
		out.GitHubApp = &sealed.GitHubApp{AppID: a.AppID, InstallationID: a.InstallationID, API: a.API}
	}
	if o := f.OAuthRefresh; o != nil {
		out.OAuthRefresh = &sealed.OAuthRefresh{TokenURL: o.TokenURL, ClientID: o.ClientID, ClientAuth: o.ClientAuth, Scope: o.Scope}
	}
	if l := f.LLM; l != nil {
		out.LLM = &sealed.LLM{Provider: l.Provider, BasePath: l.BasePath, KeyHeader: l.KeyHeader, RemoteTools: l.RemoteTools, AllowedModels: l.AllowedModels}
	}
	return out
}

type vector struct {
	Label  string       `json:"label"`
	Fields vectorFields `json:"fields"`
	Value  string       `json:"value"`
	Info   []byte       `json:"info"`
	Sealed string       `json:"sealed"`
}

type vectors struct {
	// TestKey is the private key that opens them, made for these vectors alone.
	TestKey []byte   `json:"testKey"`
	Cases   []vector `json:"cases"`
}

func shapes() []vector {
	base := vectorFields{Caller: "0123456789abcdef", Name: "secret-0", Hosts: []string{"example.com:443"}}
	with := func(change func(*vectorFields)) vector {
		f := base
		change(&f)
		return vector{Label: sealed.ValueLabel, Fields: f, Value: "a value"}
	}
	app := &vectorApp{AppID: 1, InstallationID: sealed.MaxJSONInteger}
	refresh := &vectorRefresh{TokenURL: "https://example.com/token", ClientID: "client", ClientAuth: "none"}
	model := &vectorModel{Provider: "anthropic", AllowedModels: []string{"b", "a"}}
	out := []vector{
		with(func(*vectorFields) {}),
		with(func(f *vectorFields) { f.Provider = "fixed" }),
		with(func(f *vectorFields) { f.Hosts = []string{"z.test:80", "*.a.test:443", "a.test:80", "B.test:80"} }),
		with(func(f *vectorFields) { f.PathPrefix = "/v1/x" }),
		with(func(f *vectorFields) { f.Body, f.Query = true, true }),
		with(func(f *vectorFields) {
			f.Caller, f.Name = "\"\\\b\f\n\r\t\x00\x1f\x7f", "<>&\u2028\u2029é한\U0001F600/"
		}),
		with(func(f *vectorFields) { f.Provider, f.GitHubApp = "githubApp", app }),
		with(func(f *vectorFields) {
			f.Provider, f.GitHubApp = "githubApp", &vectorApp{AppID: 2, InstallationID: 3, API: "https://github.example/api"}
		}),
		with(func(f *vectorFields) { f.Provider = "githubApp" }),
		with(func(f *vectorFields) { f.Provider, f.OAuthRefresh = "oauthRefresh", refresh }),
		with(func(f *vectorFields) {
			scoped := *refresh
			scoped.Scope = "read write"
			f.Provider, f.OAuthRefresh = "oauthRefresh", &scoped
		}),
		with(func(f *vectorFields) { f.Provider, f.LLM = "llm", model }),
		with(func(f *vectorFields) {
			f.Provider, f.LLM = "llm", &vectorModel{Provider: "openai", BasePath: "/v1", KeyHeader: "authorization", RemoteTools: "deny", AllowedModels: []string{"m"}}
		}),
		// What another provider takes is not bound.
		with(func(f *vectorFields) { f.GitHubApp, f.OAuthRefresh, f.LLM = app, refresh, model }),
	}
	secret := with(func(f *vectorFields) { f.Provider, f.OAuthRefresh = "oauthRefresh", refresh })
	secret.Label = sealed.ClientSecretLabel
	return append(out, secret)
}

// TestVectors_AreThoseOfTheLibrary writes them anew when ADAM_WRITE_VECTORS is set.
func TestVectors_AreThoseOfTheLibrary(t *testing.T) {
	t.Parallel()
	if os.Getenv("ADAM_WRITE_VECTORS") != "" {
		key, err := ecdh.X25519().GenerateKey(rand.Reader)
		require.NoError(t, err)
		out := vectors{TestKey: key.Bytes(), Cases: shapes()}
		for i := range out.Cases {
			c := &out.Cases[i]
			c.Info, err = c.Fields.sealed().Info(c.Label)
			require.NoError(t, err)
			c.Sealed, err = sealed.Seal(key.PublicKey().Bytes(), c.Info, []byte(c.Value))
			require.NoError(t, err)
		}
		text, err := json.MarshalIndent(out, "", "  ")
		require.NoError(t, err)
		require.NoError(t, os.WriteFile(vectorsFile, append(text, '\n'), 0o644))
	}
	text, err := os.ReadFile(vectorsFile)
	require.NoError(t, err)
	var kept vectors
	require.NoError(t, json.Unmarshal(text, &kept))
	key, err := ecdh.X25519().NewPrivateKey(kept.TestKey)
	require.NoError(t, err)
	require.Len(t, kept.Cases, len(shapes()))
	for _, c := range kept.Cases {
		info, err := c.Fields.sealed().Info(c.Label)
		require.NoError(t, err)
		require.Equal(t, info, c.Info)
		value, err := sealed.Open(key, info, c.Sealed)
		require.NoError(t, err)
		require.Equal(t, c.Value, string(value))
	}
}
