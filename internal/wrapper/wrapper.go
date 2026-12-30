package wrapper

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"log/slog"
	"net"
	"os"
	"path/filepath"
	"sync"
	"syscall"
	"time"

	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/launcher"
	"github.com/garamsh/adam/internal/launcher/box"
	"github.com/garamsh/adam/internal/launcher/cluster"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/descriptor"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

const (
	// again is the wait before each new try to reach the launcher.
	again = 200 * time.Millisecond
	// writeWithin is how long the launcher may take to read a message.
	writeWithin = 10 * time.Second
	// welcomeWithin is how long the launcher may take to answer the first message.
	welcomeWithin = 5 * time.Second
	// stopWithin is how long a container that is to stop waits for the core to end the plugin. It is less
	// than the 30 s that a cluster gives a Pod.
	stopWithin = 15 * time.Second
	// stopGrace is between the two signals when the core did not end it.
	stopGrace = 5 * time.Second
)

// shutOut is how long a launcher may be there without an answer before the wrapper takes it that
// somebody keeps the two apart. It is another only in tests.
var shutOut = 30 * time.Second

// Config is what the wrapper of one container is given.
type Config struct {
	// Plugin is the only one that it starts.
	Plugin string
	// Socket is where the launcher listens for this container. The token of the launcher is beside it.
	Socket string
	// Gateway is the socket of the gateway. It is there when the box names hosts, and only then.
	Gateway string
	// CA is the file with the CA of the gateway. Empty: a box with a secret does not start.
	CA string
	// Keys are the files with the keys of model APIs, by name.
	Keys map[string]string
	// Log gets what a person has to know.
	Log *slog.Logger
}

func (c Config) check() error {
	if !launcher.IsPluginName(c.Plugin) {
		return fmt.Errorf("%q is not the name of a plugin", c.Plugin)
	}
	paths := map[string]string{"the socket": c.Socket}
	if c.Gateway != "" {
		paths["the gateway"] = c.Gateway
	}
	if c.CA != "" {
		paths["the CA"] = c.CA
	}
	for name, path := range c.Keys {
		paths["the key "+name] = path
	}
	for name, path := range paths {
		if !filepath.IsAbs(path) || filepath.Clean(path) != path {
			return fmt.Errorf("%s: %q is not a clean absolute path", name, path)
		}
	}
	return nil
}

// errShutOut ends the container, so that the cluster starts it anew.
var errShutOut = errors.New("a launcher is there and does not answer: something keeps this wrapper from it")

type wrapper struct {
	config Config

	mu   sync.Mutex
	conn *net.UnixConn
	// running is nil when nothing of a plugin is left.
	running *run
	// last is how the plugin ended last.
	last *launcherv1alpha1.PluginEnded
	// untold is set while the launcher was not told of last.
	untold   bool
	stopping bool
}

// run is one start of the plugin.
type run struct {
	instance string
	// request is the number of the EndPlugin that asked for the end. 0: nobody asked.
	request uint64
	ended   chan struct{}
}

// Run does what the launcher says until ctx ends. It has to be the first process of the container.
func Run(ctx context.Context, config Config) error {
	if err := config.check(); err != nil {
		return err
	}
	if os.Getuid() == 0 {
		return errors.New("the wrapper does not run as root")
	}
	if err := box.Alone(); err != nil {
		return err
	}
	if own, err := ownUsers(); err != nil {
		return err
	} else if !own {
		config.Log.Warn("nothing but the node limits how many processes the plugin starts: its Pod has no user namespace (hostUsers: false)")
	}
	w := &wrapper{config: config}
	served := make(chan error, 1)
	go func() { served <- w.serve() }()
	select {
	case err := <-served:
		w.stop(0)
		return err
	case <-ctx.Done():
		w.stop(stopWithin)
		return nil
	}
}

// stop returns when no plugin runs, and starts none any more. The plugin has patience to end before it
// is made to.
func (w *wrapper) stop(patience time.Duration) {
	w.mu.Lock()
	w.stopping = true
	r := w.running
	w.mu.Unlock()
	if r == nil {
		return
	}
	select {
	case <-r.ended:
	case <-time.After(patience):
		w.signal(r, stopGrace)
		<-r.ended
	}
}

// serve speaks with one launcher after another. While none is there, the plugin goes on, and the next one
// takes it up. The plugin could stand between the two, so only the answer of a launcher and the lack of
// one count as well: any other failure for shutOut is an error.
func (w *wrapper) serve() error {
	var since time.Time
	for ; ; time.Sleep(again) {
		tried := time.Now()
		answered, err := w.meet()
		switch {
		case answered, errors.Is(err, fs.ErrNotExist), errors.Is(err, unix.ECONNREFUSED):
			since = time.Time{}
		case since.IsZero():
			since = tried
			w.config.Log.Warn("the launcher does not answer", "error", err)
		case time.Since(since) > shutOut:
			return errors.Join(errShutOut, err)
		}
	}
}

// meet does what a launcher says until the connection ends, and reports whether it answered at all.
func (w *wrapper) meet() (bool, error) {
	token, err := os.ReadFile(filepath.Join(filepath.Dir(w.config.Socket), cluster.TokenName))
	if err != nil {
		return false, err
	}
	conn, err := dial(w.config.Socket)
	if err != nil {
		return false, err
	}
	defer conn.Close()
	r := descriptor.NewReader(conn)
	if err := w.greet(conn, r, string(token)); err != nil {
		return false, err
	}
	w.talk(conn, r)
	return true, nil
}

// dial waits in line where others connect faster than the launcher takes them. package net does not: it
// fails at once.
func dial(path string) (*net.UnixConn, error) {
	fd, err := unix.Socket(unix.AF_UNIX, unix.SOCK_STREAM|unix.SOCK_CLOEXEC, 0)
	if err != nil {
		return nil, err
	}
	f := os.NewFile(uintptr(fd), path)
	defer f.Close()
	patience := unix.NsecToTimeval(welcomeWithin.Nanoseconds())
	if err := unix.SetsockoptTimeval(fd, unix.SOL_SOCKET, unix.SO_SNDTIMEO, &patience); err != nil {
		return nil, err
	}
	for {
		err = unix.Connect(fd, &unix.SockaddrUnix{Name: path})
		if !errors.Is(err, unix.EINTR) {
			break
		}
	}
	if err != nil {
		return nil, &os.PathError{Op: "connect", Path: path, Err: err}
	}
	conn, err := net.FileConn(f)
	if err != nil {
		return nil, err
	}
	return conn.(*net.UnixConn), nil
}

// greet says who this is and returns when the launcher answered.
func (w *wrapper) greet(conn *net.UnixConn, r *descriptor.Reader, token string) error {
	hello := &launcherv1alpha1.WrapperHello{Plugin: w.config.Plugin, Token: token}
	w.mu.Lock()
	// One whose end was not told counts as running until it is.
	if w.running != nil {
		hello.Running = &launcherv1alpha1.RunningPlugin{Plugin: w.config.Plugin, Instance: w.running.instance}
	} else if w.untold {
		hello.Running = &launcherv1alpha1.RunningPlugin{Plugin: w.config.Plugin, Instance: w.last.GetInstance()}
	}
	w.mu.Unlock()
	if err := conn.SetDeadline(time.Now().Add(welcomeWithin)); err != nil {
		return err
	}
	if err := frame.Write(conn, &launcherv1alpha1.WrapperToLauncher{Message: &launcherv1alpha1.WrapperToLauncher_Hello{Hello: hello}}); err != nil {
		return err
	}
	m := &launcherv1alpha1.LauncherToWrapper{}
	files, err := r.Next(m)
	for _, f := range files {
		_ = f.Close()
	}
	if err != nil {
		return err
	}
	if m.GetWelcome() == nil {
		return errors.New("the launcher did not begin with an answer")
	}
	return conn.SetDeadline(time.Time{})
}

// talk does what the launcher says until the connection ends.
func (w *wrapper) talk(conn *net.UnixConn, r *descriptor.Reader) {
	w.mu.Lock()
	w.conn = conn
	if w.untold {
		w.tellEnd(0)
	}
	w.mu.Unlock()
	for {
		m := &launcherv1alpha1.LauncherToWrapper{}
		files, err := r.Next(m)
		if err != nil {
			break
		}
		switch request := m.GetRequest().(type) {
		case *launcherv1alpha1.LauncherToWrapper_StartPlugin:
			w.answerStart(m.GetId(), request.StartPlugin, files)
		case *launcherv1alpha1.LauncherToWrapper_EndPlugin:
			w.answerEnd(m.GetId(), request.EndPlugin)
		default:
			w.config.Log.Error("the launcher asked for something this wrapper does not know")
			_ = conn.Close()
		}
		for _, f := range files {
			_ = f.Close()
		}
	}
	w.mu.Lock()
	defer w.mu.Unlock()
	w.conn = nil
}

func (w *wrapper) answerStart(id uint64, start *launcherv1alpha1.StartPlugin, sockets []*os.File) {
	w.mu.Lock()
	defer w.mu.Unlock()
	m := &launcherv1alpha1.WrapperToLauncher{Id: id}
	if err := w.start(start, sockets); err != nil {
		m.Message = &launcherv1alpha1.WrapperToLauncher_PluginNotStarted{PluginNotStarted: &launcherv1alpha1.PluginNotStarted{
			Plugin: start.GetPlugin(), Instance: start.GetInstance(), Reason: err.Error(),
		}}
	} else {
		m.Message = &launcherv1alpha1.WrapperToLauncher_PluginStarted{PluginStarted: &launcherv1alpha1.PluginStarted{
			Plugin: start.GetPlugin(), Instance: start.GetInstance(),
		}}
	}
	w.send(m)
}

func (w *wrapper) answerEnd(id uint64, end *launcherv1alpha1.EndPlugin) {
	w.mu.Lock()
	r := w.running
	if r == nil || r.instance != end.GetInstance() {
		ended := &launcherv1alpha1.PluginEnded{Plugin: end.GetPlugin(), Instance: end.GetInstance(), End: lost()}
		if w.last.GetInstance() == end.GetInstance() && w.last != nil {
			ended = w.last
		}
		w.send(&launcherv1alpha1.WrapperToLauncher{Id: id, Message: &launcherv1alpha1.WrapperToLauncher_PluginEnded{PluginEnded: ended}})
		w.mu.Unlock()
		return
	}
	r.request = id
	w.mu.Unlock()
	// Its end is the answer.
	w.signal(r, time.Duration(end.GetGraceMs())*time.Millisecond)
}

// signal ends a plugin with all its processes: SIGTERM, and SIGKILL after grace.
func (w *wrapper) signal(r *run, grace time.Duration) {
	send := func(signal syscall.Signal) {
		w.mu.Lock()
		defer w.mu.Unlock()
		// Another start is not meant. None is left when all have just ended.
		if w.running == r {
			_ = syscall.Kill(-1, signal)
		}
	}
	if grace == 0 {
		send(syscall.SIGKILL)
		return
	}
	send(syscall.SIGTERM)
	time.AfterFunc(grace, func() { send(syscall.SIGKILL) })
}

// follow waits for the end of a plugin and all it left, and tells it.
func (w *wrapper) follow(r *run, pid int) {
	end := lost()
	status, err := box.Await(pid)
	if err == nil {
		end = &corev1alpha1.ProcessEnd{How: &corev1alpha1.ProcessEnd_ExitStatus{ExitStatus: int32(status.ExitStatus())}}
		if status.Signaled() {
			end = &corev1alpha1.ProcessEnd{How: &corev1alpha1.ProcessEnd_Signal{Signal: int32(status.Signal())}}
		}
	}
	if err := errors.Join(err, box.EndAll()); err != nil {
		w.config.Log.Error("the end of the plugin was not seen", "error", err)
	}
	w.mu.Lock()
	defer w.mu.Unlock()
	w.running, w.untold = nil, true
	w.last = &launcherv1alpha1.PluginEnded{Plugin: w.config.Plugin, Instance: r.instance, End: end}
	if w.conn != nil {
		w.tellEnd(r.request)
	}
	close(r.ended)
}

// tellEnd tells the last end. The caller holds mu.
func (w *wrapper) tellEnd(request uint64) {
	w.untold = !w.send(&launcherv1alpha1.WrapperToLauncher{Id: request, Message: &launcherv1alpha1.WrapperToLauncher_PluginEnded{PluginEnded: w.last}})
}

// send writes to the launcher and reports whether that went well. The caller holds mu.
func (w *wrapper) send(m proto.Message) bool {
	err := w.conn.SetWriteDeadline(time.Now().Add(writeWithin))
	if err == nil {
		err = frame.Write(w.conn, m)
	}
	if err != nil {
		w.config.Log.Warn("a message did not reach the launcher", "error", err)
		_ = w.conn.Close()
	}
	return err == nil
}

func lost() *corev1alpha1.ProcessEnd {
	return &corev1alpha1.ProcessEnd{How: &corev1alpha1.ProcessEnd_Lost{Lost: &corev1alpha1.Lost{}}}
}
