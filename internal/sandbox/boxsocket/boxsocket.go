//go:build unix

// Package boxsocket reaches the launcher over its socket for the connection that may open boxes.
package boxsocket

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"sync"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/sandbox"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

const (
	firstWait = 10 * time.Millisecond
	longWait  = time.Second
)

type boxes struct {
	path string
	log  *slog.Logger

	mu sync.Mutex
	// link is nil while the launcher is not reached; reached is closed when it is.
	link    *link
	reached chan struct{}
}

// New returns the launcher behind a socket.
func New(path string, log *slog.Logger) sandbox.Boxes {
	return &boxes{path: path, log: log, reached: make(chan struct{})}
}

func (b *boxes) Run(ctx context.Context, w sandbox.Watcher) error {
	for wait := firstWait; ; {
		conn, err := (&net.Dialer{}).DialContext(ctx, "unix", b.path)
		if err != nil {
			if ctx.Err() != nil {
				return ctx.Err()
			}
			b.log.Debug("the launcher is not reached", "error", err)
			select {
			case <-ctx.Done():
				return ctx.Err()
			case <-time.After(wait):
			}
			wait = min(2*wait, longWait)
			continue
		}
		wait = firstWait
		if err := b.serve(ctx, conn, w); err != nil {
			return err
		}
		// A launcher that takes the connection and drops it at once does not keep this side busy.
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(firstWait):
		}
	}
}

// serve uses one connection until it breaks.
func (b *boxes) serve(ctx context.Context, conn net.Conn, w sandbox.Watcher) error {
	l := &link{conn: conn, waiting: map[uint64]chan *launcherv1alpha1.LauncherToSandbox{}, gone: make(chan struct{})}
	stop := context.AfterFunc(ctx, l.end)
	defer stop()
	go func() {
		err := l.read(w)
		b.log.Info("the launcher is gone", "error", err)
		l.end()
	}()
	b.mu.Lock()
	b.link = l
	close(b.reached)
	b.mu.Unlock()
	err := w.Up(ctx)
	if err != nil && !errors.Is(err, sandbox.ErrAway) {
		l.end()
		return err
	}
	<-l.gone
	b.mu.Lock()
	b.link, b.reached = nil, make(chan struct{})
	b.mu.Unlock()
	w.Down()
	return ctx.Err()
}

func (b *boxes) Wait(ctx context.Context) error {
	for {
		b.mu.Lock()
		l, reached := b.link, b.reached
		b.mu.Unlock()
		if l != nil {
			select {
			case <-l.gone:
				// Run has not noticed yet.
				reached = nil
			default:
				return nil
			}
		}
		select {
		case <-reached:
		case <-time.After(firstWait):
		case <-ctx.Done():
			return ctx.Err()
		}
	}
}

func (b *boxes) Ask(ctx context.Context, request *launcherv1alpha1.SandboxToLauncher) (*launcherv1alpha1.LauncherToSandbox, error) {
	b.mu.Lock()
	l := b.link
	b.mu.Unlock()
	if l == nil {
		return nil, sandbox.ErrAway
	}
	return l.ask(ctx, request)
}

// link is one connection.
type link struct {
	conn net.Conn
	once sync.Once
	gone chan struct{}

	sending sync.Mutex

	mu      sync.Mutex
	last    uint64
	waiting map[uint64]chan *launcherv1alpha1.LauncherToSandbox
}

func (l *link) end() {
	l.once.Do(func() {
		close(l.gone)
		_ = l.conn.Close()
	})
}

func (l *link) read(w sandbox.Watcher) error {
	for {
		m := &launcherv1alpha1.LauncherToSandbox{}
		if err := frame.Read(l.conn, m); err != nil {
			return err
		}
		// Before whoever waits for the answer goes on, so that states are seen in the order they came.
		if m.GetBoxState() != nil {
			w.BoxChanged(m.GetBoxState())
		}
		for _, state := range m.GetBoxListing().GetBoxes() {
			w.BoxChanged(state)
		}
		if m.GetId() == 0 {
			continue
		}
		l.mu.Lock()
		answer, ok := l.waiting[m.GetId()]
		delete(l.waiting, m.GetId())
		l.mu.Unlock()
		if ok {
			answer <- m
		}
	}
}

func (l *link) ask(ctx context.Context, request *launcherv1alpha1.SandboxToLauncher) (*launcherv1alpha1.LauncherToSandbox, error) {
	request = proto.CloneOf(request)
	answer := make(chan *launcherv1alpha1.LauncherToSandbox, 1)
	l.mu.Lock()
	l.last++
	request.Id = l.last
	l.waiting[request.GetId()] = answer
	l.mu.Unlock()
	defer func() {
		l.mu.Lock()
		delete(l.waiting, request.GetId())
		l.mu.Unlock()
	}()
	l.sending.Lock()
	err := frame.Write(l.conn, request)
	l.sending.Unlock()
	if errors.Is(err, frame.ErrTooLong) {
		return nil, err
	}
	if err != nil {
		l.end()
		return nil, fmt.Errorf("%w: %v", sandbox.ErrAway, err)
	}
	select {
	case m := <-answer:
		return m, nil
	case <-l.gone:
		return nil, sandbox.ErrAway
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}
