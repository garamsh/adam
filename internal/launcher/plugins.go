package launcher

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"time"

	"golang.org/x/sys/unix"
	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/internal/launcher/box"
	"github.com/garamsh/adam/internal/launcher/stop"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

const (
	// startWithin is how long a plugin's box may take until its program starts.
	startWithin = 20 * time.Second
	// lateKill is how long after a SIGKILL inside a box the launcher ends the box itself. The supervisor
	// has that time to bring the output and the end to the disk.
	lateKill = 5 * time.Second
	// MaxKey is the most bytes of a model API's key. It fits in a pipe that nobody reads.
	MaxKey = 4096
	// commandsDoor names the one door of all command boxes, which hold the same.
	commandsDoor = "commands"
	// startFile and socketsFile end the names of what the next launcher has to know of a plugin.
	startFile   = ".start"
	socketsFile = ".sockets"
)

// plugin is one start of a plugin.
type plugin struct {
	record box.Record
	start  *launcherv1alpha1.StartPlugin
	// started is closed when the program runs, and ended when nothing of the box is left.
	started, ended chan struct{}
	// sockets says which file was put in for each socket of the spec, by its place on the machine.
	sockets map[string]string
	// given is what it has of the machine. pluginsMu guards its file.
	given *given
	// asked says that the core asked for the end, and so gets it as an answer.
	asked bool
	// takenUp says that a launcher before this one started it.
	takenUp bool
}

func (l *service) StartPlugin(ctx context.Context, start *launcherv1alpha1.StartPlugin, sockets []*os.File) error {
	l.startMu.Lock()
	defer l.startMu.Unlock()
	if err := l.checkStart(start, sockets); err != nil {
		return err
	}
	folder := filepath.Join(l.at.plugins(), start.GetPlugin())
	if _, err := os.Stat(filepath.Join(folder, start.GetInstance())); err == nil {
		return fmt.Errorf("%s was started as %s before", start.GetPlugin(), start.GetInstance())
	}
	var held []*os.File
	// handed says that the box may have what is in held.
	handed := false
	if start.GetKey() != "" {
		key, err := l.machine.brainWithKey()
		if err != nil {
			return err
		}
		defer func() {
			if handed {
				_ = key.Close()
			} else {
				_ = release(key)
			}
		}()
		held = append(held, key)
	}
	opening, err := l.openDoor(ctx, "plugin-"+start.GetPlugin(), start.GetBox())
	if err != nil {
		return err
	}
	var sources []source
	if rules := start.GetCommandBox(); rules != nil {
		commands, err := l.openDoor(ctx, commandsDoor, rules)
		if err != nil {
			return fmt.Errorf("the boxes of commands: %w", err)
		}
		// Found out now, and not at the first command.
		m, err := l.commandMounts(rules, commands)
		if err != nil {
			return fmt.Errorf("the boxes of commands: %w", err)
		}
		m.close()
		sources = m.sources
	}
	p := &plugin{start: start, started: make(chan struct{}), ended: make(chan struct{}), sockets: map[string]string{}}
	m, err := l.pluginMounts(p, opening)
	if err != nil {
		return err
	}
	defer m.close()
	inherit, closeInherited, err := l.pluginFiles(start, sockets, opening)
	if err != nil {
		return err
	}
	defer closeInherited()
	// What was opened above is what the box gets, so nothing changes between this look and the mount.
	p.given = l.newGiven(start, append(sources, m.sources...))
	if err := l.machine.give(l.givenName(start), p.given); err != nil {
		return err
	}
	known := false
	defer func() {
		if !known {
			p.given.close()
		}
	}()
	held = append(held, p.given.file)

	// What is left of the start before goes only now, since until now this one could be refused.
	if err := os.RemoveAll(folder); err != nil {
		return err
	}
	if err := os.Mkdir(folder, 0o700); err != nil {
		return err
	}
	content, err := proto.Marshal(start)
	if err != nil {
		return err
	}
	given, err := json.Marshal(p.sockets)
	if err != nil {
		return err
	}
	stop.At("plugin-order.before")
	if err := errors.Join(
		writeWhole(filepath.Join(folder, start.GetInstance()+startFile), content),
		writeWhole(filepath.Join(folder, start.GetInstance()+socketsFile), given),
	); err != nil {
		return err
	}
	stop.At("plugin-order.after")
	stop.At("plugin-name.before")
	if p.record, err = box.Make(filepath.Join(folder, start.GetInstance())); err != nil {
		return err
	}
	stop.At("plugin-name.after")
	known = true
	l.pluginsMu.Lock()
	l.plugins[start.GetPlugin()] = p
	l.pluginsMu.Unlock()
	command := append([]string{start.GetProgram().GetPath()}, start.GetProgram().GetArguments()...)
	handed = true
	err = l.config.Maker.Start(p.record, box.Spec{
		Mounts: m.list, Command: command, Environment: PluginEnvironment(start.GetBox(), caTarget), Directory: "/tmp",
		StartWithin: startWithin, Inherit: inherit, Held: held,
		MaxMemory: start.GetBox().GetMaxMemoryBytes(), CPUWeight: start.GetBox().GetCpuWeight(),
	}, sync1(p.started), func() { l.pluginGone(p) })
	if err != nil {
		l.forgetPlugin(p)
		_, settled := p.record.Settle(box.CauseOther, err.Error())
		return errors.Join(err, settled)
	}
	stop.At("plugin-process.after")
	return l.awaitStart(p)
}

// sync1 returns a function that closes a channel at its first call.
func sync1(c chan struct{}) func() {
	closed := false
	return func() {
		if !closed {
			closed = true
			close(c)
		}
	}
}

// awaitStart returns when the plugin runs, or with the reason when it does not.
func (l *service) awaitStart(p *plugin) error {
	select {
	case <-p.started:
		return nil
	case <-p.ended:
	case <-time.After(startWithin + lateKill):
		if err := p.record.Kill(); err != nil {
			return err
		}
	}
	l.boxesMu.Lock()
	state, err := p.record.Settle(box.CauseOther, "its box did not come up")
	l.boxesMu.Unlock()
	if err != nil {
		return err
	}
	if state.Phase != box.NotStarted {
		// It ran, for however short a time, and its end is told as that of any other.
		return nil
	}
	l.forgetPlugin(p)
	return errors.New(strings.TrimSpace(state.Reason + " " + p.record.Notes()))
}

// checkStart refuses what can be refused before anything is touched.
func (l *service) checkStart(start *launcherv1alpha1.StartPlugin, sockets []*os.File) error {
	switch name := start.GetPlugin(); {
	case !IsPluginName(name):
		return fmt.Errorf("%q is not the name of a plugin", name)
	case !instanceName.MatchString(start.GetInstance()) || strings.HasSuffix(start.GetInstance(), startFile) || strings.HasSuffix(start.GetInstance(), socketsFile):
		return fmt.Errorf("%q does not name a start", start.GetInstance())
	case len(sockets) != 2:
		return fmt.Errorf("a plugin gets two sockets, and %d came", len(sockets))
	}
	brain := start.GetInfo().GetBrain() != nil || start.GetKey() != ""
	if brain && len(start.GetBox().GetSecrets()) > 0 {
		return errors.New("a brain's box has no secret but the key of its model's API")
	}
	if key := start.GetKey(); key != "" {
		value, ok := l.config.Secrets[key]
		if !ok {
			return fmt.Errorf("the launcher was not given the key %s", key)
		}
		if len(value) == 0 || len(value) > MaxKey {
			return fmt.Errorf("the key %s has %d bytes, not 1 to %d", key, len(value), MaxKey)
		}
	}
	if rules := start.GetCommandBox(); rules != nil {
		if len(rules.GetFolders()) == 0 {
			return errors.New("the boxes of commands have no folder, and the first is where commands start")
		}
		if len(rules.GetSockets()) > 0 {
			return errors.New("the boxes of commands get no socket of the machine")
		}
		if len(start.GetBox().GetFolders()) > 0 {
			return errors.New("the box of the connection that opens boxes names no folder of its own")
		}
	}
	l.pluginsMu.Lock()
	defer l.pluginsMu.Unlock()
	if l.plugins[start.GetPlugin()] != nil {
		return fmt.Errorf("%s still runs", start.GetPlugin())
	}
	for name, other := range l.plugins {
		if start.GetCommandBox() != nil && other.start.GetCommandBox() != nil {
			return fmt.Errorf("%s may open boxes already, and only one plugin may", name)
		}
	}
	return l.checkKeyNames(start)
}

// checkKeyNames refuses a brain's key that a box would use as a secret. It would be in two places.
func (l *service) checkKeyNames(start *launcherv1alpha1.StartPlugin) error {
	starts := []*launcherv1alpha1.StartPlugin{start}
	for _, other := range l.plugins {
		starts = append(starts, other.start)
	}
	for _, brain := range starts {
		for _, other := range starts {
			for _, secret := range slices.Concat(other.GetBox().GetSecrets(), other.GetCommandBox().GetSecrets()) {
				if brain.GetKey() != "" && secret.GetName() == brain.GetKey() {
					return fmt.Errorf("%s is the key of the brain %s, and so not a secret of %s", secret.GetName(), brain.GetPlugin(), other.GetPlugin())
				}
			}
		}
	}
	return nil
}

// pluginMounts is all that a plugin's box holds beside what every box has.
func (l *service) pluginMounts(p *plugin, opening *Opening) (_ *mounts, err error) {
	m := &mounts{}
	defer func() {
		if err != nil {
			m.close()
		}
	}()
	m.addMachine()
	path := p.start.GetProgram().GetPath()
	if err := l.addFolders(m, p.start.GetBox().GetFolders(), path); err != nil {
		return nil, err
	}
	if err := m.addOpening(opening); err != nil {
		return nil, err
	}
	for _, s := range p.start.GetBox().GetSockets() {
		if !pluginName.MatchString(s.GetName()) || s.GetName() == "gateway" || s.GetName() == "boxes" || p.sockets[s.GetSource()] != "" {
			return nil, fmt.Errorf("%q does not name a socket of its own", s.GetName())
		}
		f, err := l.wall.open(s.GetSource(), true)
		if err != nil {
			return nil, fmt.Errorf("a socket for the box: %w", err)
		}
		if err := m.addSource(SocketsTarget+"/"+s.GetName(), s.GetSource(), f, false); err != nil {
			return nil, err
		}
		info, err := f.Stat()
		if err != nil {
			return nil, err
		}
		if p.sockets[s.GetSource()], err = fileID(info); err != nil {
			return nil, err
		}
	}
	// Only in a build for tests.
	if folder := stop.Folder(l.at.body, p.start.GetPlugin()); folder != "" {
		if err := m.addOwn(stopTarget, folder, false); err != nil {
			return nil, err
		}
	}
	if rules := p.start.GetCommandBox(); rules != nil {
		if err := l.addFolders(m, rules.GetFolders(), path); err != nil {
			return nil, err
		}
		if err := errors.Join(
			m.addOwn(homeTarget, l.at.home(), true),
			m.addOwn(outputsTarget, l.at.outputs(), false),
			m.addOwn(boxesTarget, l.at.door(), false),
		); err != nil {
			return nil, err
		}
	}
	// The open file whose digest was looked at is the one that the box has and starts. It comes last, so
	// that nothing lies over it.
	program, err := l.program(p.start.GetProgram())
	if err != nil {
		return nil, fmt.Errorf("the program: %w", err)
	}
	m.add(path, program, false)
	return m, nil
}

// pluginFiles are the descriptors that a plugin inherits, in the order of
// adam.plugin.v1alpha1.StartInfo.
func (l *service) pluginFiles(start *launcherv1alpha1.StartPlugin, sockets []*os.File, opening *Opening) (files []*os.File, done func(), err error) {
	var own []*os.File
	done = func() {
		for _, f := range own {
			_ = f.Close()
		}
	}
	defer func() {
		if err != nil {
			done()
		}
	}()
	null, err := os.Open(os.DevNull)
	if err != nil {
		return nil, nil, err
	}
	own = append(own, null)
	log, err := l.openLog(start.GetPlugin())
	if err != nil {
		return nil, nil, err
	}
	own = append(own, log)

	var gateway, boxes string
	if opening != nil {
		gateway = gatewayTarget + "/" + opening.Socket
	}
	if start.GetCommandBox() != nil {
		boxes = boxesTarget + "/" + BoxesSocket
	}
	info, err := InfoFile(start, gateway, boxes)
	if err != nil {
		return nil, nil, err
	}
	own = append(own, info)
	key, err := KeyPipe(l.config.Secrets[start.GetKey()])
	if err != nil {
		return nil, nil, err
	}
	own = append(own, key)
	return []*os.File{null, log, log, sockets[0], sockets[1], info, key}, done, nil
}

// InfoFile is what a plugin is told, with the endpoints of its box. gateway and boxes are empty where
// it has none.
func InfoFile(start *launcherv1alpha1.StartPlugin, gateway, boxes string) (*os.File, error) {
	info := &pluginv1alpha1.StartInfo{}
	if start.GetInfo() != nil {
		info = proto.CloneOf(start.GetInfo())
	}
	info.Endpoints = nil
	for _, s := range start.GetBox().GetSockets() {
		info.Endpoints = append(info.Endpoints, &pluginv1alpha1.Endpoint{Name: s.GetName(), Path: SocketsTarget + "/" + s.GetName()})
	}
	if gateway != "" {
		info.Endpoints = append(info.Endpoints, &pluginv1alpha1.Endpoint{Name: "gateway", Path: gateway})
	}
	if boxes != "" {
		info.Endpoints = append(info.Endpoints, &pluginv1alpha1.Endpoint{Name: "boxes", Path: boxes})
	}
	content, err := proto.Marshal(info)
	if err != nil {
		return nil, err
	}
	return box.Memory(content)
}

// KeyPipe hands a key over: when the brain has read it, nobody can read it again. A plugin without a key
// has a pipe too, an empty one, so that it never takes another file of its own with this number for a key.
func KeyPipe(key []byte) (*os.File, error) {
	from, to, err := os.Pipe()
	if err != nil {
		return nil, err
	}
	_, err = to.Write(key)
	if err := errors.Join(err, to.Close()); err != nil {
		return nil, fmt.Errorf("hand the key over: %w", errors.Join(err, from.Close()))
	}
	return from, nil
}

func (l *service) forgetPlugin(p *plugin) {
	l.pluginsMu.Lock()
	defer l.pluginsMu.Unlock()
	if l.plugins[p.start.GetPlugin()] == p {
		delete(l.plugins, p.start.GetPlugin())
		p.given.close()
	}
}

// pluginGone is called when nothing of a plugin's box is left.
func (l *service) pluginGone(p *plugin) {
	// The start waits for this and speaks for a plugin that never ran.
	state, err := p.record.State()
	if err != nil {
		l.config.Log.Error("the end of a plugin cannot be read", "plugin", p.start.GetPlugin(), "error", err)
	}
	l.pluginsMu.Lock()
	asked := p.asked
	l.pluginsMu.Unlock()
	l.forgetPlugin(p)
	// One that a launcher before this one started was in the list, whatever came of it.
	if state.Phase == box.Ended || err != nil || p.takenUp {
		if !asked {
			l.tellPluginEnded(ended(p.start.GetPlugin(), p.start.GetInstance(), state))
		}
	}
	close(p.ended)
}

func ended(plugin, instance string, state box.State) *launcherv1alpha1.PluginEnded {
	return &launcherv1alpha1.PluginEnded{Plugin: plugin, Instance: instance, End: processEnd(state)}
}

func (l *service) EndPlugin(end *launcherv1alpha1.EndPlugin) *launcherv1alpha1.PluginEnded {
	l.pluginsMu.Lock()
	p := l.plugins[end.GetPlugin()]
	if p != nil && p.start.GetInstance() == end.GetInstance() {
		p.asked = true
	} else {
		p = nil
	}
	l.pluginsMu.Unlock()
	if p == nil {
		// It ended before, or was never there.
		if !pluginName.MatchString(end.GetPlugin()) || !instanceName.MatchString(end.GetInstance()) {
			return ended(end.GetPlugin(), end.GetInstance(), box.State{})
		}
		state, err := box.At(filepath.Join(l.at.plugins(), end.GetPlugin(), end.GetInstance())).State()
		if err != nil {
			state = box.State{}
		}
		return ended(end.GetPlugin(), end.GetInstance(), state)
	}
	grace := time.Duration(end.GetGraceMs()) * time.Millisecond
	signal := unix.SIGTERM
	if grace == 0 {
		signal = unix.SIGKILL
	}
	if err := p.record.Signal(signal, grace, ""); err != nil {
		l.config.Log.Error("a plugin does not hear that it is to end", "plugin", end.GetPlugin(), "error", err)
	}
	select {
	case <-p.ended:
	case <-time.After(grace + lateKill):
		if err := p.record.Kill(); err != nil {
			l.config.Log.Error("a plugin cannot be ended", "plugin", end.GetPlugin(), "error", err)
		}
		<-p.ended
	}
	state, err := p.record.State()
	if err != nil {
		state = box.State{}
	}
	if grace != 0 && state.End == (box.End{How: box.Signalled, Code: int32(unix.SIGKILL)}) {
		l.config.Log.Warn("a plugin did not end when it was asked to, and was killed", "plugin", end.GetPlugin(), "grace", grace)
	}
	return ended(end.GetPlugin(), end.GetInstance(), state)
}

func (l *service) Plugins() []*launcherv1alpha1.RunningPlugin {
	l.pluginsMu.Lock()
	defer l.pluginsMu.Unlock()
	out := make([]*launcherv1alpha1.RunningPlugin, 0, len(l.plugins))
	for name, p := range l.plugins {
		select {
		case <-p.started:
		default:
			// Nobody was told yet that it runs.
			continue
		}
		out = append(out, &launcherv1alpha1.RunningPlugin{Plugin: name, Instance: p.start.GetInstance()})
	}
	slices.SortFunc(out, func(a, b *launcherv1alpha1.RunningPlugin) int { return strings.Compare(a.GetPlugin(), b.GetPlugin()) })
	return out
}

// commandRules says what the boxes of commands hold.
func (l *service) commandRules() (*corev1alpha1.Box, error) {
	l.pluginsMu.Lock()
	defer l.pluginsMu.Unlock()
	p, err := l.connection()
	if err != nil {
		return nil, err
	}
	return p.start.GetCommandBox(), nil
}

// connection returns the plugin that may open boxes. The caller holds pluginsMu.
func (l *service) connection() (*plugin, error) {
	for _, p := range l.plugins {
		if p.start.GetCommandBox() != nil {
			return p, nil
		}
	}
	return nil, ErrNoConnection
}

// commandsGiven returns what the boxes of commands hold and what they are given of the machine, with
// the lock of one more box on that, which the caller closes.
func (l *service) commandsGiven() (*corev1alpha1.Box, *given, error) {
	l.pluginsMu.Lock()
	defer l.pluginsMu.Unlock()
	p, err := l.connection()
	if err != nil {
		return nil, nil, err
	}
	g := *p.given
	if g.file, err = p.given.share(); err != nil {
		return nil, nil, err
	}
	return p.start.GetCommandBox(), &g, nil
}

// takeUpPlugins finds the plugins of the launcher before this one.
func (l *service) takeUpPlugins(ctx context.Context) error {
	folders, err := os.ReadDir(l.at.plugins())
	if err != nil {
		return err
	}
	used, boxes := map[string]bool{}, map[string]*corev1alpha1.Box{}
	for _, folder := range folders {
		files, err := os.ReadDir(filepath.Join(l.at.plugins(), folder.Name()))
		if err != nil {
			return err
		}
		for _, file := range files {
			instance, ok := strings.CutSuffix(file.Name(), startFile)
			if !ok {
				continue
			}
			p, err := l.takeUpPlugin(filepath.Join(l.at.plugins(), folder.Name()), instance)
			if err != nil {
				return fmt.Errorf("%s: %w", folder.Name(), err)
			}
			if p == nil {
				continue
			}
			used[hex.EncodeToString(p.start.GetProgram().GetDigest())] = true
			boxes["plugin-"+folder.Name()] = p.start.GetBox()
			if rules := p.start.GetCommandBox(); rules != nil {
				boxes[commandsDoor] = rules
			}
		}
	}
	if err := l.takeUpDoors(ctx, boxes); err != nil {
		l.config.Log.Error("the boxes that run have lost their doors", "error", err)
	}
	return l.dropPrograms(used)
}

// takeUpPlugin returns a plugin that still runs. The end of one that does not is told to the core.
func (l *service) takeUpPlugin(folder, instance string) (*plugin, error) {
	content, err := os.ReadFile(filepath.Join(folder, instance+startFile))
	if err != nil {
		return nil, err
	}
	start := &launcherv1alpha1.StartPlugin{}
	if err := proto.Unmarshal(content, start); err != nil {
		return nil, err
	}
	p := &plugin{
		record: box.At(filepath.Join(folder, instance)), start: start,
		started: make(chan struct{}), ended: make(chan struct{}), sockets: map[string]string{}, takenUp: true,
	}
	if _, err := os.Stat(p.record.Path()); errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err := p.record.Repair(); err != nil {
		return nil, err
	}
	// The core got no answer for one that is still on its way, and starts the plugin under a new name.
	state, err := p.record.Settle(box.CauseAsked, "the launcher ended before the plugin started")
	if err != nil {
		return nil, err
	}
	switch state.Phase {
	case box.Running:
	case box.Ended:
		l.untold = append(l.untold, ended(start.GetPlugin(), instance, state))
		return nil, nil
	case box.NotStarted, box.Waiting:
		return nil, nil
	default:
		panic(unsaid("the phase", state.Phase))
	}
	given, err := os.ReadFile(filepath.Join(folder, instance+socketsFile))
	if err != nil {
		return nil, err
	}
	if err := json.Unmarshal(given, &p.sockets); err != nil {
		return nil, err
	}
	if p.given, err = l.machine.takeUp(l.givenName(start), l.newGiven(start, sourcesNow(start))); err != nil {
		return nil, err
	}
	l.plugins[start.GetPlugin()] = p
	close(p.started)
	go func() {
		if err := p.record.Follow(func() {}); err != nil {
			l.config.Log.Error("a plugin is not watched", "plugin", start.GetPlugin(), "error", err)
			return
		}
		l.pluginGone(p)
	}()
	return p, nil
}

// endPluginsWithOldSockets ends each plugin that has the old socket of a program that made a new one,
// since a box that runs cannot get another. The core starts it again. A socket that is only gone ends
// nothing.
func (l *service) endPluginsWithOldSockets() {
	l.pluginsMu.Lock()
	defer l.pluginsMu.Unlock()
	for name, p := range l.plugins {
		for _, s := range p.start.GetBox().GetSockets() {
			now, err := os.Stat(s.GetSource())
			if err != nil || now.Mode().Type() != os.ModeSocket {
				continue
			}
			if id, err := fileID(now); err != nil || id == p.sockets[s.GetSource()] {
				continue
			}
			l.config.Log.Info("a plugin ends, since a socket it was given was made anew", "plugin", name, "socket", s.GetName())
			if err := p.record.Signal(unix.SIGTERM, 10*time.Second, ""); err != nil {
				l.config.Log.Error("a plugin does not hear that it is to end", "plugin", name, "error", err)
			}
			break
		}
	}
}

// fileID names a file on this machine. While a box has the file, no other gets the same name.
func fileID(info os.FileInfo) (string, error) {
	stat, ok := info.Sys().(*syscall.Stat_t)
	if !ok {
		return "", errors.New("this system does not number its files")
	}
	return fmt.Sprintf("%d:%d", stat.Dev, stat.Ino), nil
}
