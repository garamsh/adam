//go:build unix

package plugin_test

import (
	"fmt"
	"io"
	"os"
	"os/exec"
	"strings"
	"syscall"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// TestMain is the plugin itself where TestInherit starts this program again.
func TestMain(m *testing.M) {
	if os.Getenv("ADAM_TEST_INHERIT") != "" {
		if err := inherit(); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		os.Exit(0)
	}
	os.Exit(m.Run())
}

func inherit() error {
	if os.Getenv("ADAM_TEST_INHERIT") == "open" {
		// A file of this process takes the number that was not given.
		for range 8 {
			if _, err := os.Open(os.Args[0]); err != nil {
				return err
			}
		}
	}
	in, err := plugin.Inherit()
	if err != nil {
		return err
	}
	if _, err := plugin.Inherit(); err == nil {
		return fmt.Errorf("took the descriptors twice")
	}
	if _, err := io.WriteString(in.Halt, "halt"); err != nil {
		return err
	}
	key := "none"
	if in.Key != nil {
		key = in.Key.Expose()
	}
	holder := struct{ key *plugin.Key }{in.Key}
	inside := struct{ holder struct{ key plugin.Key } }{}
	if in.Key != nil {
		inside.holder.key = *in.Key
	}
	printed := fmt.Sprintf("%v %+v %#v %v %+v %#v", holder, holder, holder, inside, inside, inside)
	open, err := exec.Command("sh", "-c", `for n in 3 4 5 6; do if [ -e /dev/fd/$n ]; then echo $n; fi; done`).Output()
	if err != nil {
		return err
	}
	_, err = fmt.Fprintf(in.Main, "%s|%s|%t|%s", in.Info.GetPlugin(), key, in.Key != nil && strings.Contains(printed, key), open)
	return err
}

// start starts this program as a plugin that inherits everything but one number, how being what
// TestMain reads, and returns what it wrote on its main and halt sockets and on its standard error.
func start(t *testing.T, how, key string, without int) (string, string, string, error) {
	t.Helper()
	var files [4]*os.File
	var ends [2]*os.File
	for i := range ends {
		pair, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
		require.NoError(t, err)
		syscall.CloseOnExec(pair[0])
		syscall.CloseOnExec(pair[1])
		files[i], ends[i] = os.NewFile(uintptr(pair[0]), "socket"), os.NewFile(uintptr(pair[1]), "socket")
	}
	info, err := proto.Marshal(&pluginv1alpha1.StartInfo{Plugin: "desk"})
	require.NoError(t, err)
	for i, content := range []string{string(info), key} {
		read, write, err := os.Pipe()
		require.NoError(t, err)
		_, err = write.WriteString(content)
		require.NoError(t, err)
		require.NoError(t, write.Close())
		files[2+i] = read
	}
	program, err := os.Executable()
	require.NoError(t, err)
	cmd := exec.Command(program)
	cmd.Env = append(os.Environ(), "ADAM_TEST_INHERIT="+how)
	cmd.ExtraFiles = files[:]
	if without != 0 {
		cmd.ExtraFiles[without-3] = nil
	}
	var stderr strings.Builder
	cmd.Stderr = &stderr
	require.NoError(t, cmd.Start())
	for _, file := range files {
		if file != nil {
			require.NoError(t, file.Close())
		}
	}
	failed := cmd.Wait()
	var said [2]string
	for i, end := range ends {
		if without == 3+i {
			continue
		}
		data, err := io.ReadAll(end)
		require.NoError(t, err)
		said[i] = string(data)
	}
	return said[0], said[1], stderr.String(), failed
}

func TestInherit(t *testing.T) {
	tests := []struct{ name, key, want string }{
		{"a key", "sk-secret\r\n", "desk|sk-secret|false|"},
		{"no key", "", "desk|none|false|"},
		{"a key that is only a line break", "\n", "desk|none|false|"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			main, halt, stderr, err := start(t, "1", tt.key, 0)
			require.NoError(t, err, stderr)
			assert.Equal(t, tt.want, main)
			assert.Equal(t, "halt", halt)
		})
	}
	for number := 3; number <= 6; number++ {
		t.Run(fmt.Sprintf("without %d", number), func(t *testing.T) {
			_, _, stderr, err := start(t, "1", "sk-secret", number)
			require.Error(t, err)
			assert.Contains(t, stderr, fmt.Sprintf("descriptor %d was not inherited", number))
		})
	}
	t.Run("a file of its own at the number", func(t *testing.T) {
		_, _, stderr, err := start(t, "open", "sk-secret", 6)
		require.Error(t, err)
		assert.Contains(t, stderr, "descriptor 6 was not inherited, and this process opened it")
	})
	t.Run("a key that is not text", func(t *testing.T) {
		_, _, stderr, err := start(t, "1", "sk-\xff", 0)
		require.Error(t, err)
		assert.Contains(t, stderr, "not text")
	})
}
