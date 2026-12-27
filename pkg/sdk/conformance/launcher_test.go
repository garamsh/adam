//go:build unix

package conformance_test

import (
	"fmt"
	"net"
	"os"
	"path/filepath"
	"syscall"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/durationpb"
	"google.golang.org/protobuf/types/known/structpb"

	"github.com/garamsh/adam/pkg/sdk/conformance"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
	"github.com/garamsh/adam/pkg/sdk/frame"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// The PC sandbox connection opens a command at the launcher. The test is the core that starts it.
func TestStartFake_ASandboxOpensACommandAtTheLauncher(t *testing.T) {
	body, work := folders(t)
	conformance.StartFake(t, "launcher", body)
	conn, err := net.Dial("unix", filepath.Join(body, "launcher.sock"))
	require.NoError(t, err)
	defer conn.Close()

	self, err := os.Executable()
	require.NoError(t, err)
	settings, err := structpb.NewStruct(map[string]any{"folder": work})
	require.NoError(t, err)
	folder := &corev1alpha1.Folder{Source: work, Target: work, Writable: true}
	main, theirMain := pair(t)
	defer main.Close()
	halt, theirHalt := pair(t)
	defer halt.Close()
	require.NoError(t, descriptor.Write(conn.(*net.UnixConn), &launcherv1alpha1.CoreToLauncher{
		Id: 1,
		Request: &launcherv1alpha1.CoreToLauncher_StartPlugin{StartPlugin: &launcherv1alpha1.StartPlugin{
			Plugin: "desk", Instance: "one",
			Program:    program(t, self, "plugin", "sandbox"),
			Info:       &pluginv1alpha1.StartInfo{Plugin: "desk", Settings: settings},
			Box:        &corev1alpha1.Box{},
			CommandBox: &corev1alpha1.Box{Folders: []*corev1alpha1.Folder{folder}},
		}},
	}, theirMain, theirHalt))
	require.NoError(t, theirMain.Close())
	require.NoError(t, theirHalt.Close())

	answer := &launcherv1alpha1.LauncherToCore{}
	require.NoError(t, frame.Read(conn, answer))
	require.Equal(t, "desk", answer.GetPluginStarted().GetPlugin(), answer.String())
	require.NoError(t, main.SetReadDeadline(time.Now().Add(10*time.Second)))
	state := &launcherv1alpha1.BoxState{}
	require.NoError(t, frame.Read(main, state))
	assert.Zero(t, state.GetEnded().GetExitStatus())
	assert.NotNil(t, state.GetEnded().GetHow())
	made, err := os.ReadFile(filepath.Join(work, "made"))
	require.NoError(t, err)
	assert.Equal(t, "by a command\n", string(made))
}

func pair(t *testing.T) (net.Conn, *os.File) {
	t.Helper()
	numbers, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM|syscall.SOCK_CLOEXEC, 0)
	require.NoError(t, err)
	file := os.NewFile(uintptr(numbers[0]), "ours")
	ours, err := net.FileConn(file)
	require.NoError(t, err)
	require.NoError(t, file.Close())
	return ours, os.NewFile(uintptr(numbers[1]), "theirs")
}

// runSandbox opens one command and tells the test, in place of a core, how it ended.
func runSandbox() error {
	inherited, err := plugin.Inherit()
	if err != nil {
		return err
	}
	var path string
	for _, endpoint := range inherited.Info.GetEndpoints() {
		if endpoint.GetName() == "boxes" {
			path = endpoint.GetPath()
		}
	}
	conn, err := net.Dial("unix", path)
	if err != nil {
		return fmt.Errorf("reach the launcher: %w", err)
	}
	defer conn.Close()
	err = frame.Write(conn, &launcherv1alpha1.SandboxToLauncher{
		Id: 1,
		Request: &launcherv1alpha1.SandboxToLauncher_OpenBox{OpenBox: &launcherv1alpha1.OpenBox{
			Name:           &launcherv1alpha1.BoxName{RepeatKey: "k", Sending: 1},
			Command:        []string{"/bin/sh", "-c", "echo by a command > made"},
			Folder:         inherited.Info.GetSettings().GetFields()["folder"].GetStringValue(),
			MaxOutputBytes: 1 << 20,
			StartWithin:    durationpb.New(time.Minute),
		}},
	})
	for err == nil {
		told := &launcherv1alpha1.LauncherToSandbox{}
		if err = frame.Read(conn, told); err != nil {
			break
		}
		if not := told.GetBoxNotOpened(); not != nil {
			return fmt.Errorf("the launcher opened no box: %s", not)
		}
		if state := told.GetBoxState(); state.GetEnded() != nil {
			return frame.Write(inherited.Main, proto.Message(state))
		}
	}
	return err
}
