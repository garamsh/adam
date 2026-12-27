package cli_test

import (
	"crypto/sha256"
	"encoding/base64"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func digest(content string) string {
	sum := sha256.Sum256([]byte(content))
	return base64.StdEncoding.EncodeToString(sum[:])
}

func TestSpecIsFilledInWithWhatTheMachineKnows(t *testing.T) {
	const written = "sha256:0000000000000000000000000000000000000000000000000000000000000001"
	m := newMachine(t, `name: demo
plugins:
  - name: desk
    program: {path: adam-sandbox}
    connection:
      reach: REACH_IN_BOX
      command_box:
        folders:
          - {source: ~/work, target: /work, writable: true}
          - {source: near, target: /near}
          - {source: '', target: /own}
        hosts: ["git.example.com:443"]
  - name: llm
    program: {path: ./brain, digest: `+written+`}
    settings: {half: 0.5, big: 0x10, text: "true", on: true, none: ~, word: yes}
    brain:
      settings:
        instructions: |
          Work.
        models:
          - {provider: example, name: m, window_tokens: 200000, max_answer_tokens: 32000}
kinds:
  - package: arm.binpb
events: {max_bytes: 18446744073709551615}
`)
	m.write("libexec/adam/adam-sandbox", "sandbox")
	m.write("arm.binpb", "package")
	m.run()

	spec := configured(t, m.body)

	in := func(parts ...string) string { return filepath.Join(append([]string{m.dir}, parts...)...) }
	assert.JSONEq(t, `{
	  "name": "demo",
	  "plugins": [
	    {"name": "desk",
	     "program": {"path": "`+in("libexec", "adam", "adam-sandbox")+`", "digest": "`+digest("sandbox")+`"},
	     "connection": {"reach": "REACH_IN_BOX", "command_box": {
	       "folders": [
	         {"source": "`+in("home", "work")+`", "target": "/work", "writable": true},
	         {"source": "`+in("near")+`", "target": "/near"},
	         {"target": "/own"}],
	       "hosts": ["git.example.com:443"]}}},
	    {"name": "llm",
	     "program": {"path": "`+in("brain")+`", "digest": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAE="},
	     "settings": {"half": 0.5, "big": 16, "text": "true", "on": true, "none": null, "word": "yes"},
	     "brain": {"settings": {"instructions": "Work.\n", "models": [
	       {"provider": "example", "name": "m", "window_tokens": 200000, "max_answer_tokens": 32000}]}}}
	  ],
	  "kinds": [{"package": "`+base64.StdEncoding.EncodeToString([]byte("package"))+`"}],
	  "events": {"max_bytes": "18446744073709551615"}
	}`, spec)
}

func TestSpecThatCannotBecomeTheMessageIsRefused(t *testing.T) {
	tests := []struct{ name, spec, want string }{
		{"an empty file", "", "the file is empty"},
		{"two documents", "name: demo\n---\nname: demo\n", "more than one YAML document"},
		{"a name that is not known", "name: demo\nplugin: []\n", "plugin: there is no such field"},
		{"a name of the JSON form", "name: demo\ninternetLimited: true\n", "internetLimited: there is no such field"},
		{"a name not known deep down", "name: demo\nplugins: [{box: {folder: []}}]\n", "plugins[0].box.folder: there is no such field"},
		{"a name twice", "name: demo\nname: demo\n", `"name" is there twice`},
		{"a name twice in settings", "name: demo\nplugins: [{settings: {a: 1, a: 2}}]\n", `"a" is there twice`},
		{"an anchor", "name: &n demo\n", "anchors are not read"},
		{"an alias", "name: demo\nplugins: [*p]\n", "unknown anchor"},
		{"an infinity", "name: demo\nplugins: [{settings: {a: .inf}}]\n", "infinity"},
		{"a tag", "name: !!str demo\n", "tags are not read"},
		{"an enum as a number", "name: demo\nplugins: [{connection: {reach: 1}}]\n", "not its number"},
		{"an enum name that is not known", "name: demo\nplugins: [{connection: {reach: NEAR}}]\n", "NEAR"},
		{"a value where a list is wanted", "name: demo\nplugins: llm\n", "plugins: want a list"},
		{"a value where a mapping is wanted", "name: demo\nplugins: [llm]\n", "plugins[0]: want a mapping"},
		{"a digest of another form", "name: demo\nplugins: [{program: {path: x, digest: abc}}]\n", "want `sha256:`"},
		{"a program that is not there", "name: demo\nplugins: [{name: llm, program: {path: gone}}]\n", `plugin "llm"`},
		{"a name of a body that is not one", "name: ../demo\n", "not the name of a body"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			m := newMachine(t, test.spec)

			_, err := m.call("run", m.spec)

			require.ErrorContains(t, err, test.want)
		})
	}
}
