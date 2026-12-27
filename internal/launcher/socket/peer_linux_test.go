package socket

import (
	"log/slog"
	"net"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/protobuf/proto"

	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
)

func TestPeer_AnEventThatComesDuringARequestWaitsForItsAnswer(t *testing.T) {
	t.Parallel()
	listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: filepath.Join(folderOfTests, "peer"), Net: "unix"})
	require.NoError(t, err)
	defer listener.Close()
	far, err := net.Dial("unix", listener.Addr().String())
	require.NoError(t, err)
	defer far.Close()
	near, err := listener.AcceptUnix()
	require.NoError(t, err)
	defer near.Close()
	numbered := func(n uint64) *launcherv1alpha1.LauncherToCore { return &launcherv1alpha1.LauncherToCore{Id: n} }

	p := &peer{conn: near, log: slog.Default()}
	p.tell(numbered(1))
	p.answer(func() proto.Message {
		// The answer to another request does not wait.
		p.reply(numbered(2))
		p.tell(numbered(4))
		p.tell(numbered(5))
		return numbered(3)
	})
	p.tell(numbered(6))
	in := descriptor.NewReader(far.(*net.UnixConn))
	for n := range uint64(6) {
		m := &launcherv1alpha1.LauncherToCore{}
		_, err := in.Next(m)
		require.NoError(t, err)
		assert.Equal(t, n+1, m.GetId())
	}
}
