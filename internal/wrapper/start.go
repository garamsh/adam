package wrapper

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"syscall"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher"
	"github.com/garamsh/adam/internal/launcher/box"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// temporary is the folder that is empty at each start.
const temporary = "/tmp"

// readable are the folders of the image that every plugin may read and start programs from.
var readable = []string{"/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/etc"}

// taken are the places at, over and below which a spec puts no folder.
var taken = append([]string{"/proc", "/sys", "/dev", temporary}, readable...)

// start starts the plugin. The caller holds mu.
func (w *wrapper) start(s *launcherv1alpha1.StartPlugin, sockets []*os.File) error {
	b := s.GetBox()
	switch {
	case s.GetPlugin() != w.config.Plugin:
		return fmt.Errorf("this container is for %s, and not for %q", w.config.Plugin, s.GetPlugin())
	case s.GetInstance() == "":
		return errors.New("the start has no name")
	case len(sockets) != 2:
		return fmt.Errorf("a plugin gets two sockets, and %d came", len(sockets))
	case w.stopping:
		return errors.New("the container is to stop")
	case w.running != nil:
		return fmt.Errorf("%s still runs", w.config.Plugin)
	case s.GetCommandBox() != nil:
		return errors.New("a cluster has no boxes of commands: a computer runs them")
	case len(b.GetHosts()) > 0 && w.config.Gateway == "":
		return errors.New("its box names hosts, and the wrapper was told of no gateway (--gateway)")
	case launcher.NeedsCA(b) && w.config.CA == "":
		return errors.New("its box has a secret, and the wrapper was told of no CA (--ca)")
	case (s.GetInfo().GetBrain() != nil || s.GetKey() != "") && len(b.GetSecrets()) > 0:
		return errors.New("a brain's box has no secret but the key of its model's API")
	}
	o := order{
		Program: s.GetProgram().GetPath(), Arguments: s.GetProgram().GetArguments(), CA: w.config.CA,
		Environment: launcher.PluginEnvironment(b, w.config.CA),
	}
	if err := checkProgram(s.GetProgram()); err != nil {
		return err
	}
	if err := w.addFolders(&o, b.GetFolders()); err != nil {
		return err
	}
	for _, socket := range b.GetSockets() {
		path := filepath.Join(launcher.SocketsTarget, socket.GetName())
		if !launcher.IsPluginName(socket.GetName()) {
			return fmt.Errorf("%q does not name a socket", socket.GetName())
		}
		if info, err := os.Stat(path); err != nil {
			return fmt.Errorf("a socket for the box: %w", err)
		} else if info.Mode().Type() != os.ModeSocket {
			return fmt.Errorf("%s is not a socket", path)
		}
	}
	key, err := w.key(s.GetKey())
	if err != nil {
		return err
	}
	if err := empty(temporary); err != nil {
		return err
	}
	var gateway string
	if len(b.GetHosts()) > 0 {
		gateway = w.config.Gateway
	}
	pid, err := spawn(o, s, sockets, gateway, key)
	if err != nil {
		return err
	}
	w.running = &run{instance: s.GetInstance(), ended: make(chan struct{})}
	go w.follow(w.running, pid)
	return nil
}

func checkProgram(p *corev1alpha1.Program) error {
	if !filepath.IsAbs(p.GetPath()) || filepath.Clean(p.GetPath()) != p.GetPath() {
		return fmt.Errorf("%q is not a clean absolute path of a program", p.GetPath())
	}
	if len(p.GetDigest()) == 0 {
		// The image is named by its own.
		return nil
	}
	f, err := os.Open(p.GetPath())
	if err != nil {
		return fmt.Errorf("the program: %w", err)
	}
	defer f.Close()
	hash := sha256.New()
	if _, err := io.Copy(hash, f); err != nil {
		return fmt.Errorf("the program: %w", err)
	}
	if !bytes.Equal(hash.Sum(nil), p.GetDigest()) {
		return fmt.Errorf("%s has another digest than the one it is to be started by", p.GetPath())
	}
	return nil
}

// addFolders lets the plugin have the folders of its spec, which whoever made the Pod mounted there.
func (w *wrapper) addFolders(o *order, folders []*corev1alpha1.Folder) error {
	kept := []string{w.config.Socket}
	for _, path := range w.config.Keys {
		kept = append(kept, path)
	}
	for _, path := range slices.Clone(kept) {
		// A cluster mounts a secret as links to where its present version is.
		real, err := filepath.EvalSymlinks(path)
		if err != nil {
			return fmt.Errorf("what the plugin may not have: %w", err)
		}
		kept = append(kept, real)
	}
	for _, path := range kept {
		for _, folder := range append([]string{temporary, o.Program}, readable...) {
			if within(path, folder) {
				return fmt.Errorf("%s is in %s, which every plugin may read", path, folder)
			}
		}
	}
	for _, folder := range folders {
		target := folder.GetTarget()
		if !filepath.IsAbs(target) || filepath.Clean(target) != target {
			return fmt.Errorf("%q is not a clean absolute path of a folder", target)
		}
		real, err := filepath.EvalSymlinks(target)
		if err != nil {
			return fmt.Errorf("a folder for the box: %w", err)
		}
		if real != target {
			return fmt.Errorf("%s leads to %s, and a folder is mounted at its own place", target, real)
		}
		for _, other := range taken {
			if within(target, other) || within(other, target) {
				return fmt.Errorf("nothing can be put at %s, since the box has something else at %s", target, other)
			}
		}
		for _, path := range kept {
			if within(path, target) {
				return fmt.Errorf("the folder %s holds what the plugin may not have", target)
			}
		}
		if folder.GetWritable() && within(o.Program, target) {
			return fmt.Errorf("the plugin could change its own program in %s", target)
		}
		if folder.GetWritable() {
			o.Writable = append(o.Writable, target)
		} else {
			o.Readable = append(o.Readable, target)
		}
	}
	return nil
}

func within(path, folder string) bool {
	return path == folder || folder == "/" || strings.HasPrefix(path, folder+"/")
}

// key reads the key of that name, which the plugin itself cannot open.
func (w *wrapper) key(name string) ([]byte, error) {
	if name == "" {
		return nil, nil
	}
	path, ok := w.config.Keys[name]
	if !ok {
		return nil, fmt.Errorf("the wrapper was not given the key %s", name)
	}
	value, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("the key %s: %w", name, err)
	}
	value = bytes.TrimSuffix(bytes.TrimSuffix(value, []byte("\n")), []byte("\r"))
	if len(value) == 0 || len(value) > launcher.MaxKey {
		return nil, fmt.Errorf("the key %s has %d bytes, not 1 to %d", name, len(value), launcher.MaxKey)
	}
	return value, nil
}

// empty removes all that is in a folder, which has to be one to write in.
func empty(folder string) error {
	if err := unix.Access(folder, unix.W_OK); err != nil {
		return fmt.Errorf("the container has no %s to write in: %w", folder, err)
	}
	entries, err := os.ReadDir(folder)
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if err := os.RemoveAll(filepath.Join(folder, entry.Name())); err != nil {
			return fmt.Errorf("empty %s: %w", folder, err)
		}
	}
	return nil
}

// spawn starts this program again as Verb, which becomes the plugin, and returns when it did.
func spawn(o order, s *launcherv1alpha1.StartPlugin, sockets []*os.File, gateway string, key []byte) (int, error) {
	var own []*os.File
	defer func() {
		for _, f := range own {
			_ = f.Close()
		}
	}()
	keep := func(f *os.File, err error) (*os.File, error) {
		if err == nil {
			own = append(own, f)
		}
		return f, err
	}
	null, err := keep(os.Open(os.DevNull))
	if err != nil {
		return 0, err
	}
	info, err := keep(launcher.InfoFile(s, gateway, ""))
	if err != nil {
		return 0, err
	}
	secret, err := keep(launcher.KeyPipe(key))
	if err != nil {
		return 0, err
	}
	content, err := json.Marshal(o)
	if err != nil {
		return 0, err
	}
	told, err := keep(box.Memory(content))
	if err != nil {
		return 0, err
	}
	from, to, err := os.Pipe()
	if err != nil {
		return 0, err
	}
	defer from.Close()
	files := []uintptr{null.Fd(), 1, 2, sockets[0].Fd(), sockets[1].Fd(), info.Fd(), secret.Fd(), told.Fd(), to.Fd()}
	pid, err := syscall.ForkExec("/proc/self/exe", []string{"adam-wrapper", Verb}, &syscall.ProcAttr{
		Env: []string{}, Files: files, Sys: &syscall.SysProcAttr{Setsid: true},
	})
	if err := errors.Join(err, to.Close()); err != nil {
		return 0, fmt.Errorf("start the plugin: %w", err)
	}
	// It is closed when the plugin runs, and says why when it does not.
	reason, err := io.ReadAll(from)
	if err == nil && len(reason) == 0 {
		return pid, nil
	}
	if err == nil {
		err = errors.New(string(reason))
	}
	_ = syscall.Kill(pid, syscall.SIGKILL)
	if _, waited := box.Await(pid); waited != nil {
		err = errors.Join(err, waited)
	}
	return 0, err
}
