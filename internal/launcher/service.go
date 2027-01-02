package launcher

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sync"
	"time"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/stop"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// lookEvery is how often the logs and the sockets of the specs are looked at.
const lookEvery = 5 * time.Second

// lockPatience is how long a new launcher waits for the lock of the one before.
const lockPatience = 2 * time.Second

// Service is what the launcher does for the core and for the connection that may open boxes.
type Service interface {
	// Tell has events told to e from now on, beginning with the ends of plugins nobody was told of.
	Tell(e Events)

	// StartPlugin starts a plugin and returns when it runs. sockets are its main and its halt socket;
	// the caller closes them. An error says why the plugin does not run.
	StartPlugin(ctx context.Context, start *launcherv1alpha1.StartPlugin, sockets []*os.File) error
	// EndPlugin ends a plugin and returns when none of its processes is left.
	EndPlugin(end *launcherv1alpha1.EndPlugin) *launcherv1alpha1.PluginEnded
	// Plugins returns what runs.
	Plugins() []*launcherv1alpha1.RunningPlugin

	// CoreRuns says which process is the core, whose program no box may change. It fails when one of
	// another body may, and the core is not to be served then.
	CoreRuns(pid int) error

	// CheckUnit returns why a unit may not be on this machine. For one that may, and that acts here
	// outside a box, it returns the lock that keeps every brain with a key out for as long as the file
	// is open anywhere. It is for the core, and the caller closes its own. For any other it is nil.
	CheckUnit(reach pluginv1alpha1.Reach) (*os.File, error)

	// Unit returns what the connection registers.
	Unit() (*launcherv1alpha1.Unit, error)
	// OpenBox takes the name of a box, has it started and returns where its output goes. ErrBoxExists:
	// the name was used. Any other error: it was not, and nothing starts.
	OpenBox(open *launcherv1alpha1.OpenBox) (output string, err error)
	// LookAtBox settles what became of a box and returns it.
	LookAtBox(name *launcherv1alpha1.BoxName) (*launcherv1alpha1.BoxState, error)
	// SignalBox signals a box and returns what is known of it then.
	SignalBox(signal *launcherv1alpha1.SignalBox) (*launcherv1alpha1.BoxState, error)
	// ForgetBox lets what is kept of all sendings of an action go.
	ForgetBox(repeatKey string) error
	// EraseBoxes ends every box whose key begins with this and deletes all that is kept of each.
	EraseBoxes(keyPrefix string) error
	// Boxes returns every box that is not forgotten.
	Boxes() ([]*launcherv1alpha1.BoxState, error)

	// Close stops the work of the launcher. What runs goes on.
	Close() error
}

type service struct {
	config Config
	at     folders
	// body is the body's folder with no link in its path.
	body    string
	wall    wall
	machine machine
	mark    []byte
	lock    *os.File
	stop    chan struct{}
	stopped sync.WaitGroup

	agentMu sync.Mutex

	// programs run outside every box, beside the core's.
	programs []program
	// unknown says why the program of the launcher or of the command line is not known.
	unknown error
	coreMu  sync.Mutex
	// core is nil before the core connected.
	core        *program
	coreUnknown error

	doorsMu sync.Mutex
	doors   map[string]Door
	// openings are those of doors, as the gateway gave them last.
	openings map[string]Opening

	eventsMu sync.Mutex
	events   Events
	untold   []*launcherv1alpha1.PluginEnded

	// startMu is held for the whole of a start, so that two starts do not pass the same check.
	startMu   sync.Mutex
	pluginsMu sync.Mutex
	plugins   map[string]*plugin

	// boxesMu is held for each change of a box's folder.
	boxesMu sync.Mutex
}

// NewService takes up the folder of a body, with all that still runs or ended while no launcher was
// there.
func NewService(ctx context.Context, config Config) (Service, error) {
	info, err := os.Stat(config.Folder)
	if err != nil {
		return nil, fmt.Errorf("the body's folder: %w", err)
	}
	if !info.IsDir() || info.Mode().Perm()&0o077 != 0 {
		return nil, fmt.Errorf("%s is not a folder that its owner alone opens", config.Folder)
	}
	stop.In(filepath.Join(config.Folder, "stop", "launcher"))
	w, err := newWall(config.Folder)
	if err != nil {
		return nil, err
	}
	body, err := filepath.EvalSymlinks(config.Folder)
	if err != nil {
		return nil, err
	}
	if config.MaxBoxes == 0 {
		config.MaxBoxes = DefaultMaxBoxes
	}
	if config.MaxOutput == 0 {
		config.MaxOutput = DefaultMaxOutput
	}
	if config.KeptFor == 0 {
		config.KeptFor = DefaultKeptFor
	}
	programs, unknown := ownPrograms(config)
	l := &service{
		programs: programs, unknown: unknown, body: body,
		config: config, at: folders{config.Folder}, wall: w, machine: machine{folder: w.bodies + "/.machine"},
		stop: make(chan struct{}), doors: map[string]Door{}, plugins: map[string]*plugin{},
	}
	for _, folder := range []string{
		l.at.launcher(), l.at.agent(), l.at.home(), l.at.outputs(), l.at.boxes(), l.at.forgotten(), l.at.plugins(), l.at.programs(), l.at.door(), l.at.logs(),
	} {
		if err := os.MkdirAll(folder, 0o700); err != nil {
			return nil, err
		}
	}
	if l.lock, err = os.OpenFile(l.at.lock(), os.O_CREATE|os.O_RDWR, 0o600); err != nil {
		return nil, err
	}
	fail := func(err error) (Service, error) { return nil, errors.Join(err, l.lock.Close()) }
	if err := takeLock(ctx, l.lock); err != nil {
		return fail(fmt.Errorf("another launcher runs for %s: %w", config.Folder, err))
	}
	if l.mark, err = l.ownMark(); err != nil {
		return fail(fmt.Errorf("the mark: %w", err))
	}
	if err := l.machine.notePrograms(filepath.Base(l.body), func(p *bodyPrograms) { p.Others = programs }); err != nil {
		return fail(err)
	}
	if err := l.takeUpPlugins(ctx); err != nil {
		return fail(fmt.Errorf("take up the plugins: %w", err))
	}
	if err := l.takeUpBoxes(); err != nil {
		return fail(fmt.Errorf("take up the boxes: %w", err))
	}
	l.stopped.Go(l.look)
	return l, nil
}

// takeLock waits a while for a lock that stays after its launcher: a process that the launcher was
// starting when it ended holds every open file of the launcher until it becomes its program.
func takeLock(ctx context.Context, lock *os.File) error {
	ctx, cancel := context.WithTimeout(ctx, lockPatience)
	defer cancel()
	for {
		err := unix.Flock(int(lock.Fd()), unix.LOCK_EX|unix.LOCK_NB)
		if !errors.Is(err, unix.EWOULDBLOCK) && !errors.Is(err, unix.EINTR) {
			return err
		}
		select {
		case <-ctx.Done():
			return err
		case <-time.After(5 * time.Millisecond):
		}
	}
}

// look does what is done from time to time.
func (l *service) look() {
	// A short time for which things are kept is looked after as often as it takes to keep to it.
	often, seldom := time.NewTicker(lookEvery), time.NewTicker(max(min(time.Hour, l.keptFor()/10), time.Second))
	defer often.Stop()
	defer seldom.Stop()
	for {
		select {
		case <-l.stop:
			return
		case <-often.C:
			if err := l.trimLogs(); err != nil {
				l.config.Log.Error("the logs of the plugins are not kept within their limit", "error", err)
			}
			l.endPluginsWithOldSockets()
		case <-seldom.C:
			if err := l.dropForgotten(time.Now()); err != nil {
				l.config.Log.Error("what is kept of old commands is not deleted", "error", err)
			}
		}
	}
}

func (l *service) Tell(e Events) {
	l.eventsMu.Lock()
	defer l.eventsMu.Unlock()
	l.events = e
	if e == nil {
		return
	}
	for _, ended := range l.untold {
		e.PluginEnded(ended)
	}
	l.untold = nil
}

func (l *service) tellPluginEnded(ended *launcherv1alpha1.PluginEnded) {
	l.eventsMu.Lock()
	defer l.eventsMu.Unlock()
	if l.events == nil {
		l.untold = append(l.untold, ended)
		return
	}
	l.events.PluginEnded(ended)
}

func (l *service) tellBox(state *launcherv1alpha1.BoxState) {
	l.eventsMu.Lock()
	defer l.eventsMu.Unlock()
	if l.events != nil {
		l.events.BoxChanged(state)
	}
}

func (l *service) Close() error {
	close(l.stop)
	l.stopped.Wait()
	l.closeGiven()
	return errors.Join(l.closeDoors(), l.lock.Close())
}

// closeGiven leaves what the plugins were given to their boxes, which hold it too.
func (l *service) closeGiven() {
	l.pluginsMu.Lock()
	defer l.pluginsMu.Unlock()
	for _, p := range l.plugins {
		p.given.close()
	}
}
