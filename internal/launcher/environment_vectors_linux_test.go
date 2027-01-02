package launcher

import (
	"bytes"
	"encoding/json"
	"os"
	"testing"

	corev1beta1 "github.com/garamsh/adam/sdk/go/contract/adam/core/v1beta1"
)

// The tests of run/launcher give the same boxes to the Rust launcher and expect these environments.
const environmentVectors = "../../run/launcher/tests/environment.json"

type environmentVector struct {
	Hosts   bool              `json:"hosts"`
	Secrets []secretVector    `json:"secrets"`
	Own     map[string]string `json:"own"`
	Plugin  []string          `json:"plugin"`
	Command []string          `json:"command"`
}

type secretVector struct {
	Name        string `json:"name"`
	Placeholder string `json:"placeholder"`
	Sent        bool   `json:"sent"`
}

func TestVectors_AreThoseOfTheEnvironments(t *testing.T) {
	sent := secretVector{Name: "git-token", Placeholder: "adam-secret-1", Sent: true}
	unsent := secretVector{Name: "a2", Placeholder: "adam-secret-2"}
	vectors := []environmentVector{
		{},
		{Hosts: true},
		{Secrets: []secretVector{unsent}},
		{Hosts: true, Secrets: []secretVector{sent, unsent}},
		{Own: map[string]string{"A": "", "PATH": "/x", "TERM": "xterm", "b": "c=d"}},
		{Hosts: true, Secrets: []secretVector{sent}, Own: map[string]string{"HTTP_PROXY": "", "ADAM_SECRET_GIT_TOKEN": "mine"}},
	}
	for i := range vectors {
		v := &vectors[i]
		box := &corev1beta1.Box{}
		if v.Hosts {
			box.Hosts = []string{"example.com:443"}
		}
		for _, s := range v.Secrets {
			secret := &corev1beta1.Secret{Name: s.Name, Placeholder: s.Placeholder}
			if s.Sent {
				secret.Hosts = []string{"example.com"}
			}
			box.Secrets = append(box.Secrets, secret)
		}
		v.Plugin = PluginEnvironment(box, "/run/adam/plugin-ca.pem")
		command, err := commandEnvironment(box, v.Own)
		if err != nil {
			t.Fatal(err)
		}
		v.Command = command
	}
	want, err := json.MarshalIndent(vectors, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	want = append(want, '\n')
	if os.Getenv("ADAM_WRITE_VECTORS") != "" {
		if err := os.WriteFile(environmentVectors, want, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	held, err := os.ReadFile(environmentVectors)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(held, want) {
		t.Errorf("%s is not what the launcher makes; run with ADAM_WRITE_VECTORS=1", environmentVectors)
	}
}
