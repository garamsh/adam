package cluster

import (
	"context"
	"crypto/subtle"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"os"
	"slices"
	"sync"
	"time"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

// writeWithin is how long a wrapper may take to read a message.
const writeWithin = 10 * time.Second

// maxStrangers is how many connections may be there that did not say the token yet. The wrapper says it at
// once, so the more there are, the surer its own is read before others push it out.
const maxStrangers = 128

// maxHello is the most bytes of what a stranger says. All of them together so take little of the launcher's
// memory, whatever length they name.
const maxHello = 4 << 10

// container is one plugin container, seen through its wrapper.
type container struct {
	name string
	// token is what only the wrapper can read.
	token    string
	log      *slog.Logger
	listener *net.UnixListener
	tell     func(*launcherv1alpha1.PluginEnded)

	mu sync.Mutex
	// link is nil while the wrapper is away.
	link *link
	// changed is closed and made anew when a wrapper came.
	changed chan struct{}
	// running is nil when no plugin runs.
	running *run
	last    *launcherv1alpha1.PluginEnded
	// unwanted is a start of which the core was told that it failed. It is ended if it did not.
	unwanted string
	closed   bool
}

// link is a connection of the wrapper, which said the token.
type link struct {
	conn *net.UnixConn
	id   uint64
	gone chan struct{}
}

// run is one start of the plugin.
type run struct {
	instance string
	// started says that the wrapper said so.
	started bool
	// answer gets why the plugin did not start, nil when it did.
	answer chan error
	// asked is the end that the core asked for, nil while it did not.
	asked *launcherv1alpha1.EndPlugin
	// ended is closed when result is set.
	ended  chan struct{}
	result *launcherv1alpha1.PluginEnded
}

func newRun(instance string) *run {
	return &run{instance: instance, answer: make(chan error, 1), ended: make(chan struct{})}
}

func lost(plugin, instance string) *launcherv1alpha1.PluginEnded {
	return &launcherv1alpha1.PluginEnded{Plugin: plugin, Instance: instance, End: &corev1alpha1.ProcessEnd{
		How: &corev1alpha1.ProcessEnd_Lost{Lost: &corev1alpha1.Lost{}},
	}}
}

// accept serves the wrapper, one connection of it at a time. The plugin runs as the same user and can
// connect too, as often as it likes. So a connection counts for nothing before it said the token, and of
// those that did not, the oldest makes room for a new one.
func (c *container) accept() {
	var serving sync.WaitGroup
	defer serving.Wait()
	busy := make(chan struct{}, 1)
	var mu sync.Mutex
	var strangers []*net.UnixConn
	var warn sync.Once
	for {
		conn, err := c.listener.AcceptUnix()
		if err != nil {
			if !errors.Is(err, net.ErrClosed) {
				c.log.Error("no wrapper can connect any more", "error", err)
			}
			mu.Lock()
			defer mu.Unlock()
			for _, stranger := range strangers {
				_ = stranger.Close()
			}
			return
		}
		mu.Lock()
		if len(strangers) == maxStrangers {
			_ = strangers[0].Close()
			strangers = strangers[1:]
		}
		strangers = append(strangers, conn)
		mu.Unlock()
		serving.Go(func() {
			defer conn.Close()
			r := descriptor.NewReader(conn)
			hello, err := c.hear(conn, r)
			mu.Lock()
			strangers = slices.DeleteFunc(strangers, func(other *net.UnixConn) bool { return other == conn })
			mu.Unlock()
			if err != nil {
				// Once, since the plugin decides how often it happens.
				warn.Do(func() { c.log.Warn("who connected is not the wrapper of this plugin", "error", err) })
				return
			}
			select {
			case busy <- struct{}{}:
				defer func() { <-busy }()
				c.serve(conn, r, hello)
			default:
				// The end of the wrapper's last connection was not seen yet. It comes again.
			}
		})
	}
}

// next reads what the wrapper says, which has no use for descriptors here.
func next(r *descriptor.Reader) (*launcherv1alpha1.WrapperToLauncher, error) {
	m := &launcherv1alpha1.WrapperToLauncher{}
	files, err := r.Next(m)
	for _, f := range files {
		_ = f.Close()
	}
	return m, err
}

// hear returns the hello of the wrapper, and an error for whoever does not say the token.
func (c *container) hear(conn *net.UnixConn, r *descriptor.Reader) (*launcherv1alpha1.WrapperHello, error) {
	if err := conn.SetReadDeadline(time.Now().Add(writeWithin)); err != nil {
		return nil, err
	}
	r.Limit(maxHello)
	first, err := next(r)
	if err != nil {
		return nil, err
	}
	hello := first.GetHello()
	if subtle.ConstantTimeCompare([]byte(hello.GetToken()), []byte(c.token)) != 1 || hello.GetPlugin() != c.name {
		return nil, errors.New("it does not say the token of this start")
	}
	r.Limit(frame.MaxSize)
	return hello, conn.SetReadDeadline(time.Time{})
}

func (c *container) serve(conn *net.UnixConn, r *descriptor.Reader, hello *launcherv1alpha1.WrapperHello) {
	l := &link{conn: conn, gone: make(chan struct{})}
	if !c.meet(l, hello.GetRunning().GetInstance()) {
		return
	}
	defer c.part(l)
	for {
		m, err := next(r)
		if err != nil {
			return
		}
		switch m := m.GetMessage().(type) {
		case *launcherv1alpha1.WrapperToLauncher_PluginStarted:
			c.answered(m.PluginStarted.GetInstance(), nil)
		case *launcherv1alpha1.WrapperToLauncher_PluginNotStarted:
			c.answered(m.PluginNotStarted.GetInstance(), errors.New(m.PluginNotStarted.GetReason()))
		case *launcherv1alpha1.WrapperToLauncher_PluginEnded:
			c.mu.Lock()
			if c.running != nil && c.running.instance == m.PluginEnded.GetInstance() {
				c.finish(&launcherv1alpha1.PluginEnded{Plugin: c.name, Instance: c.running.instance, End: m.PluginEnded.GetEnd()})
			}
			c.mu.Unlock()
		default:
			c.log.Error("the wrapper said something this launcher does not know")
			return
		}
	}
}

// meet takes up a wrapper that says which start of its plugin runs, empty for none.
func (c *container) meet(l *link, instance string) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return false
	}
	c.link = l
	close(c.changed)
	c.changed = make(chan struct{})
	if err := c.send(&launcherv1alpha1.LauncherToWrapper{Request: &launcherv1alpha1.LauncherToWrapper_Welcome_{
		Welcome: &launcherv1alpha1.LauncherToWrapper_Welcome{},
	}}); err != nil {
		c.log.Warn("the wrapper does not hear that it is known", "error", err)
	}
	if c.running != nil && c.running.instance != instance {
		// The container was started anew, and all of the one before went with it.
		c.finish(lost(c.name, c.running.instance))
	}
	switch {
	case instance == "":
	case c.running != nil:
		if c.running.asked != nil {
			c.sendEnd(c.running.asked)
		}
	case instance == c.unwanted:
		c.sendEnd(&launcherv1alpha1.EndPlugin{Plugin: c.name, Instance: instance})
	default:
		// The launcher before this one started it.
		c.running = newRun(instance)
		c.running.started = true
	}
	return true
}

// part is called when a wrapper went away.
func (c *container) part(l *link) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.link = nil
	close(l.gone)
	r := c.running
	if r == nil {
		return
	}
	if !r.started {
		c.unwanted, c.running = r.instance, nil
		r.answer <- errors.New("the wrapper of its container went away before it answered")
		return
	}
	time.AfterFunc(awayFor, func() {
		c.mu.Lock()
		defer c.mu.Unlock()
		if c.link == nil && c.running == r && !c.closed {
			c.unwanted = r.instance
			c.finish(lost(c.name, r.instance))
		}
	})
}

func (c *container) answered(instance string, err error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	r := c.running
	if r == nil || r.instance != instance || r.started {
		return
	}
	if err != nil {
		c.running = nil
	}
	r.started = err == nil
	r.answer <- err
}

// finish notes the end of what runs. The caller holds mu.
func (c *container) finish(ended *launcherv1alpha1.PluginEnded) {
	r := c.running
	c.running, c.last, r.result = nil, ended, ended
	close(r.ended)
	// Who asked gets it as the answer.
	if r.asked == nil {
		c.tell(ended)
	}
}

// send writes to the wrapper. The caller holds mu.
func (c *container) send(m *launcherv1alpha1.LauncherToWrapper, files ...*os.File) error {
	c.link.id++
	m.Id = c.link.id
	err := c.link.conn.SetWriteDeadline(time.Now().Add(writeWithin))
	if err == nil {
		err = descriptor.Write(c.link.conn, m, files...)
	}
	if err != nil {
		// Its reader sees the end and does the rest.
		_ = c.link.conn.Close()
	}
	return err
}

func (c *container) sendEnd(end *launcherv1alpha1.EndPlugin) {
	if err := c.send(&launcherv1alpha1.LauncherToWrapper{Request: &launcherv1alpha1.LauncherToWrapper_EndPlugin{EndPlugin: end}}); err != nil {
		c.log.Warn("the wrapper does not hear that its plugin is to end", "error", err)
	}
}

// await returns when the wrapper is there.
func (c *container) await(ctx context.Context, late <-chan time.Time) (*link, error) {
	for {
		c.mu.Lock()
		l, changed := c.link, c.changed
		c.mu.Unlock()
		if l != nil {
			return l, nil
		}
		select {
		case <-changed:
		case <-ctx.Done():
			return nil, ctx.Err()
		case <-late:
			return nil, errors.New("the wrapper of its container is not there")
		}
	}
}

func (c *container) start(ctx context.Context, start *launcherv1alpha1.StartPlugin, sockets []*os.File) error {
	if _, err := c.await(ctx, time.After(metWithin)); err != nil {
		return err
	}
	c.mu.Lock()
	if c.running != nil {
		c.mu.Unlock()
		return fmt.Errorf("%s still runs", c.name)
	}
	if c.link == nil {
		c.mu.Unlock()
		return errors.New("the wrapper of its container went away")
	}
	r := newRun(start.GetInstance())
	c.running = r
	l := c.link
	err := c.send(&launcherv1alpha1.LauncherToWrapper{Request: &launcherv1alpha1.LauncherToWrapper_StartPlugin{StartPlugin: start}}, sockets...)
	c.mu.Unlock()
	if err != nil {
		c.log.Warn("a start did not reach the wrapper", "error", err)
	}
	select {
	case err := <-r.answer:
		return err
	case <-time.After(startWithin):
		// The end of the connection is the answer then.
		_ = l.conn.Close()
		return <-r.answer
	}
}

func (c *container) end(end *launcherv1alpha1.EndPlugin) *launcherv1alpha1.PluginEnded {
	c.mu.Lock()
	r := c.running
	if r == nil || r.instance != end.GetInstance() {
		defer c.mu.Unlock()
		if c.last != nil && c.last.GetInstance() == end.GetInstance() {
			return c.last
		}
		return lost(end.GetPlugin(), end.GetInstance())
	}
	r.asked = end
	if c.link != nil {
		c.sendEnd(end)
	}
	c.mu.Unlock()
	select {
	case <-r.ended:
	case <-time.After(time.Duration(end.GetGraceMs())*time.Millisecond + awayFor + lateEnd):
		c.mu.Lock()
		if c.running == r {
			c.log.Error("the wrapper does not end its plugin")
			c.unwanted = r.instance
			c.finish(lost(c.name, r.instance))
		}
		c.mu.Unlock()
	}
	return r.result
}

// runs names the start that runs, empty when none does.
func (c *container) runs() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.running == nil || !c.running.started {
		return ""
	}
	return c.running.instance
}

func (c *container) close() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.closed = true
	if c.link != nil {
		_ = c.link.conn.Close()
	}
	return c.listener.Close()
}
