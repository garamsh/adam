package wrapper

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"maps"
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

// always are the places at which kubelets and runtimes mount something of their own, whatever the Pod says.
// They were seen with containerd, CRI-O and Docker, with a user namespace for the Pod and without one. What is
// mounted in /proc and /sys differs too much between runtimes and nodes to be named.
var always = []string{
	"/dev", "/dev/console", "/dev/full", "/dev/mqueue", "/dev/null", "/dev/pts", "/dev/random", "/dev/shm",
	"/dev/termination-log", "/dev/tty", "/dev/urandom", "/dev/zero",
	"/etc/group", "/etc/hostname", "/etc/hosts", "/etc/passwd", "/etc/resolv.conf",
	"/run/.containerenv",
	// An image may have /var/run as a link to /run.
	"/run/secrets/kubernetes.io/serviceaccount", "/var/run/secrets/kubernetes.io/serviceaccount",
}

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
	case len(b.GetHosts()) == 0 && w.config.Gateway != "":
		return errors.New("its box names no host, and its container has a gateway")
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
	if err := writable(filepath.Dir(w.config.Socket), nil); err != nil {
		return fmt.Errorf("the folder of the launcher's socket: %w", err)
	}
	var named []string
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
		named = append(named, socket.GetName())
	}
	if err := onlySockets(launcher.SocketsTarget, named); err != nil {
		return err
	}
	key, err := w.key(s.GetKey())
	if err != nil {
		return err
	}
	if err := w.onlyKnown(o); err != nil {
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

// onlyKnown is an error when the container has a mount that is not the runtime's own and that neither the
// spec nor the wrapper's options lead to. Through a socket in it the plugin could reach what its spec does not
// give it.
func (w *wrapper) onlyKnown(o order) error {
	// A volume may bring this program into the image of a plugin.
	self, err := os.Executable()
	if err != nil {
		return err
	}
	files := []string{self, o.Program, w.config.Socket}
	for _, path := range slices.Concat([]string{w.config.Gateway, w.config.CA}, slices.Collect(maps.Values(w.config.Keys))) {
		if path != "" {
			files = append(files, path)
		}
	}
	folders := slices.Concat([]string{"/proc", "/sys", launcher.SocketsTarget}, o.Readable, o.Writable)
	places, err := mountsBelow("/")
	if err != nil {
		return err
	}
	unknown := slices.DeleteFunc(places, func(place string) bool {
		return place == temporary || slices.Contains(always, place) ||
			slices.ContainsFunc(files, func(file string) bool { return within(file, place) }) ||
			slices.ContainsFunc(folders, func(folder string) bool { return within(place, folder) })
	})
	if len(unknown) > 0 {
		return fmt.Errorf("the container has mounts that its spec does not name and the wrapper was not told of: %s", strings.Join(unknown, ", "))
	}
	return nil
}

// onlySockets is an error when a folder holds another socket than those named. Other files are no way out,
// and the node's side may keep some there.
func onlySockets(folder string, named []string) error {
	return filepath.WalkDir(folder, func(path string, entry fs.DirEntry, err error) error {
		if errors.Is(err, fs.ErrNotExist) {
			return nil
		}
		if err != nil || entry.IsDir() {
			return err
		}
		// A link leads to a socket as well as the socket itself.
		info, err := os.Stat(path)
		if errors.Is(err, fs.ErrNotExist) {
			return nil
		}
		if err != nil {
			return err
		}
		name, err := filepath.Rel(folder, path)
		if err != nil {
			return err
		}
		if info.Mode().Type() == os.ModeSocket && !slices.Contains(named, name) {
			return fmt.Errorf("its box does not name the socket %s, which its container has in %s", name, folder)
		}
		return nil
	})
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
	kept := []string{filepath.Dir(w.config.Socket)}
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
	for _, folder := range o.Readable {
		if err := writable(folder, o.Writable); err != nil {
			return err
		}
	}
	return nil
}

// writable is an error when a folder, or what is mounted in it and is not in but, is not mounted read-only.
// Landlock keeps a plugin from the content of files and not from their modes and times, which the
// owner may change.
func writable(folder string, but []string) error {
	places, err := mountsBelow(folder)
	if err != nil {
		return err
	}
	places = slices.DeleteFunc(places, func(place string) bool {
		return slices.ContainsFunc(but, func(b string) bool { return within(place, b) })
	})
	for _, place := range append(places, folder) {
		var is unix.Statfs_t
		if err := unix.Statfs(place, &is); err != nil {
			return fmt.Errorf("%s: %w", place, err)
		}
		if is.Flags&unix.ST_RDONLY == 0 {
			return fmt.Errorf("%s is to be read only, and it is mounted for writing", place)
		}
	}
	return nil
}

// mountsBelow are the places in a folder, and not the folder itself, at which something is mounted.
func mountsBelow(folder string) ([]string, error) {
	mounts, err := os.ReadFile("/proc/self/mountinfo")
	if err != nil {
		return nil, err
	}
	var places []string
	for line := range strings.Lines(string(mounts)) {
		fields := strings.Fields(line)
		if len(fields) < 5 {
			return nil, fmt.Errorf("a mount that cannot be read: %q", line)
		}
		if place := octal.Replace(fields[4]); place != folder && within(place, folder) {
			places = append(places, place)
		}
	}
	return places, nil
}

// octal undoes how the kernel writes a path in a list of mounts.
var octal = strings.NewReplacer(`\040`, " ", `\011`, "\t", `\012`, "\n", `\134`, `\`)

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

// empty removes all that is in a folder, which has to be one to write in. It removes nothing when something
// is mounted in it, since that belongs to whoever made the Pod.
func empty(folder string) error {
	if err := unix.Access(folder, unix.W_OK); err != nil {
		return fmt.Errorf("the container has no %s to write in: %w", folder, err)
	}
	places, err := mountsBelow(folder)
	if err != nil {
		return err
	}
	if len(places) > 0 {
		return fmt.Errorf("%s is emptied before each start, and the container has a mount in it at %s", folder, places[0])
	}
	entries, err := os.ReadDir(folder)
	if err != nil {
		return err
	}
	for _, entry := range entries {
		path := filepath.Join(folder, entry.Name())
		if os.RemoveAll(path) == nil {
			continue
		}
		// A folder without the right to write keeps what is in it. No link is followed.
		if err := filepath.WalkDir(path, func(path string, entry fs.DirEntry, err error) error {
			if err == nil && entry.IsDir() {
				return os.Chmod(path, 0o700)
			}
			return err
		}); err != nil {
			return fmt.Errorf("empty %s: %w", folder, err)
		}
		if err := os.RemoveAll(path); err != nil {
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
