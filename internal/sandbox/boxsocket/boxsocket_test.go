//go:build unix

package boxsocket_test

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/garamsh/adam/internal/sandbox"
	"github.com/garamsh/adam/internal/sandbox/boxsocket"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

const patience = 20 * time.Second

// watcher tells what it is told, in one order.
type watcher struct{ seen chan string }

func (w watcher) Up(context.Context) error { w.seen <- "up"; return nil }
func (w watcher) Down()                    { w.seen <- "down" }
func (w watcher) BoxChanged(state *launcherv1alpha1.BoxState) {
	w.seen <- state.GetName().GetRepeatKey()
}

func (w watcher) next(t *testing.T) string {
	t.Helper()
	select {
	case s := <-w.seen:
		return s
	case <-time.After(patience):
		require.FailNow(t, "nothing was told")
		return ""
	}
}

func TestBoxes_ComeBackWithTheLauncher(t *testing.T) {
	folder, err := os.MkdirTemp("", "")
	require.NoError(t, err)
	defer os.RemoveAll(folder)
	path := filepath.Join(folder, "s")
	boxes, w := boxsocket.New(path, slog.New(slog.DiscardHandler)), watcher{seen: make(chan string, 16)}
	ctx, stop := context.WithCancel(t.Context())
	over := make(chan error, 1)
	go func() { over <- boxes.Run(ctx, w) }()
	list := &launcherv1alpha1.SandboxToLauncher{Request: &launcherv1alpha1.SandboxToLauncher_ListBoxes{ListBoxes: &launcherv1alpha1.ListBoxes{}}}
	_, err = boxes.Ask(ctx, list)
	require.ErrorIs(t, err, sandbox.ErrAway, "nobody listens yet")

	for range 2 {
		listener, err := net.Listen("unix", path)
		require.NoError(t, err)
		conn, err := listener.Accept()
		require.NoError(t, err)
		require.Equal(t, "up", w.next(t))
		require.NoError(t, boxes.Wait(ctx))

		type result struct {
			answer *launcherv1alpha1.LauncherToSandbox
			err    error
		}
		ask := func() chan result {
			out := make(chan result, 1)
			go func() {
				answer, err := boxes.Ask(ctx, list)
				out <- result{answer, err}
			}()
			return out
		}
		// Two at once, answered the other way round, each with a state that is told before its answer.
		first, second := &launcherv1alpha1.SandboxToLauncher{}, &launcherv1alpha1.SandboxToLauncher{}
		one := ask()
		require.NoError(t, frame.Read(conn, first))
		two := ask()
		require.NoError(t, frame.Read(conn, second))
		require.NotEqual(t, first.GetId(), second.GetId())
		answer := func(id uint64, key string) *launcherv1alpha1.LauncherToSandbox {
			state := &launcherv1alpha1.BoxState{Name: &launcherv1alpha1.BoxName{RepeatKey: key, Sending: 1}}
			return &launcherv1alpha1.LauncherToSandbox{Id: id, Message: &launcherv1alpha1.LauncherToSandbox_BoxListing{
				BoxListing: &launcherv1alpha1.BoxListing{Boxes: []*launcherv1alpha1.BoxState{state}},
			}}
		}
		require.NoError(t, frame.Write(conn, answer(second.GetId(), "second")))
		got := <-two
		require.NoError(t, got.err)
		assert.Equal(t, "second", got.answer.GetBoxListing().GetBoxes()[0].GetName().GetRepeatKey())
		require.Len(t, w.seen, 1, "told before the answer")
		assert.Equal(t, "second", w.next(t))

		// The launcher ends with a request unanswered.
		require.NoError(t, errors.Join(listener.Close(), conn.Close()))
		require.ErrorIs(t, (<-one).err, sandbox.ErrAway)
		require.Equal(t, "down", w.next(t))
	}
	stop()
	require.ErrorIs(t, <-over, context.Canceled)
}
