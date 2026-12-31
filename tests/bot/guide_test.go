//go:build linux

package bot_test

import (
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

// guideBot is a body of docs/guide in the folder that the guides have a person make, with the files of
// docs/example as they are. The guides need no model, no key and no network.
func guideBot(t *testing.T, name, spec string) *bot {
	t.Helper()
	// Short, for the paths of the sockets.
	home, err := os.MkdirTemp("", "bot-")
	require.NoError(t, err)
	t.Cleanup(func() { assert.NoError(t, os.RemoveAll(home)) })
	try := filepath.Join(home, "try-adam")
	for _, folder := range []string{filepath.Join(home, work), filepath.Join(try, "conformance"), filepath.Join(try, "dice")} {
		require.NoError(t, os.MkdirAll(folder, 0o700))
	}
	require.NoError(t, os.Link(filepath.Join(programs, "adam-conformance"), filepath.Join(try, "conformance", "adam-conformance")))
	for _, file := range []string{"first-bot.yaml", "dice/bot.yaml"} {
		content, err := os.ReadFile(filepath.Join("../../docs/example", file))
		require.NoError(t, err)
		require.NoError(t, os.WriteFile(filepath.Join(try, file), content, 0o600))
	}
	return &bot{t: t, home: home, spec: filepath.Join(try, spec), name: name}
}

func TestGuide_TheFirstBodyRunsACommandInItsFolder(t *testing.T) {
	b := guideBot(t, "first", "first-bot.yaml")
	b.start()
	b.registered("desk")

	b.adam("say", b.name, "run echo hello > /work/hello.txt; ls /work")

	assert.Equal(t, "done\nexit 0: hello.txt", b.said(1))
	assert.Equal(t, "hello\n", b.file("hello.txt"))
}

func TestGuide_ThePluginOfTheGuideIsAttachedAndCalled(t *testing.T) {
	b := guideBot(t, "dice", "dice/bot.yaml")
	output, err := exec.Command("go", "build", "-o", filepath.Join(filepath.Dir(b.spec), "dice"), "../../docs/example/dice").CombinedOutput()
	require.NoError(t, err, string(output))
	b.start()
	b.registered("dice")

	b.adam("say", b.name, "call roll {\"sides\":6}\ncall roll {\"sides\":1}\ncall throw {}")

	assert.Regexp(t, `^done\nanswer: rolled [1-6]\nOUTCOME_FAILED: sides has to be .*\nOUTCOME_FAILED: there is no such tool$`, b.said(1))
}
