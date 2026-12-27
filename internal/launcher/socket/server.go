// Package socket serves the launcher's contract, adam.launcher.v1alpha1, over Unix sockets.
package socket

import (
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log/slog"
	"net"
	"os"
	"sync"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/launcher"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
)

// Server is the launcher's side of both sockets.
type Server struct {
	service launcher.Service
	log     *slog.Logger
	// met is told of the process at the other end of each connection of the core. It may be nil.
	met func(pid int)

	core *net.UnixListener
	// boxes is nil where no box of commands is opened.
	boxes *net.UnixListener

	mu sync.Mutex
	// atCore and atBoxes are the present connections. A new one takes the place of the one before.
	atCore, atBoxes *peer
}

// Listen opens the socket for the core and the one for the connection that may open boxes. boxesPath is
// empty where no box of commands is opened.
func Listen(service launcher.Service, corePath, boxesPath string, met func(pid int), log *slog.Logger) (*Server, error) {
	s := &Server{service: service, log: log, met: met}
	var err error
	if boxesPath != "" {
		if s.boxes, err = ListenAt(boxesPath); err != nil {
			return nil, err
		}
	}
	// The last, since who waits for the launcher waits for this one.
	if s.core, err = ListenAt(corePath); err != nil {
		if s.boxes != nil {
			err = errors.Join(err, s.boxes.Close())
		}
		return nil, err
	}
	return s, nil
}

// ListenAt opens a socket that only this user connects to, in place of the one that is there.
func ListenAt(path string) (*net.UnixListener, error) {
	// Longer ones do not fit in the address of a Unix socket on macOS.
	if len(path) > 103 {
		return nil, fmt.Errorf("the path of a socket has at most 103 bytes: %s", path)
	}
	// The one of a launcher that ended. No other runs, or this one had not come so far.
	if err := os.Remove(path); err != nil && !errors.Is(err, fs.ErrNotExist) {
		return nil, err
	}
	listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: path, Net: "unix"})
	if err != nil {
		return nil, err
	}
	if err := os.Chmod(path, 0o600); err != nil {
		return nil, errors.Join(err, listener.Close())
	}
	return listener, nil
}

// Serve answers until ctx ends.
func (s *Server) Serve(ctx context.Context) error {
	s.service.Tell(s)
	stop := context.AfterFunc(ctx, func() {
		_ = s.core.Close()
		if s.boxes != nil {
			_ = s.boxes.Close()
		}
		s.mu.Lock()
		defer s.mu.Unlock()
		for _, p := range []*peer{s.atCore, s.atBoxes} {
			if p != nil {
				_ = p.conn.Close()
			}
		}
	})
	defer stop()
	failed := make(chan error, 2)
	go func() { failed <- s.accept(s.core, &s.atCore, func(p *peer) { s.serveCore(ctx, p) }) }()
	go func() {
		if s.boxes == nil {
			failed <- nil
			return
		}
		failed <- s.accept(s.boxes, &s.atBoxes, s.serveBoxes)
	}()
	err := errors.Join(<-failed, <-failed)
	if ctx.Err() != nil {
		return nil
	}
	return err
}

// accept serves one connection at a time. A new one means that the other side was started anew.
func (s *Server) accept(listener *net.UnixListener, at **peer, serve func(*peer)) error {
	var before sync.WaitGroup
	for {
		conn, err := listener.AcceptUnix()
		if err != nil {
			before.Wait()
			return err
		}
		p := &peer{conn: conn, log: s.log}
		s.mu.Lock()
		old := *at
		*at = p
		s.mu.Unlock()
		if old != nil {
			_ = old.conn.Close()
		}
		before.Wait()
		before.Go(func() {
			serve(p)
			_ = conn.Close()
			s.mu.Lock()
			if *at == p {
				*at = nil
			}
			s.mu.Unlock()
		})
	}
}

// PluginEnded tells the core. Without one it is lost, and the core asks what runs when it comes.
func (s *Server) PluginEnded(ended *launcherv1alpha1.PluginEnded) {
	s.mu.Lock()
	p := s.atCore
	s.mu.Unlock()
	if p != nil {
		p.tell(&launcherv1alpha1.LauncherToCore{Message: &launcherv1alpha1.LauncherToCore_PluginEnded{PluginEnded: ended}})
	}
}

// BoxChanged tells the connection that may open boxes. Without one it asks for all when it comes.
func (s *Server) BoxChanged(state *launcherv1alpha1.BoxState) {
	s.mu.Lock()
	p := s.atBoxes
	s.mu.Unlock()
	if p != nil {
		p.tell(&launcherv1alpha1.LauncherToSandbox{Message: &launcherv1alpha1.LauncherToSandbox_BoxState{BoxState: state}})
	}
}

// read calls take for each request, until the connection ends. take closes the files that came with it.
func read[M proto.Message](p *peer, fresh func() M, take func(M, []*os.File) error) {
	r := descriptor.NewReader(p.conn)
	for {
		m := fresh()
		files, err := r.Next(m)
		if err != nil {
			if !errors.Is(err, io.EOF) && !errors.Is(err, net.ErrClosed) {
				p.log.Warn("a connection to the launcher broke off", "error", err)
			}
			return
		}
		if err := take(m, files); err != nil {
			// There is no answer that says so. The other side asks again on a new connection.
			p.log.Error("a request could not be answered", "error", err)
			return
		}
	}
}
