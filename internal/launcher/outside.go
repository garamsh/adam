package launcher

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/sys/unix"

	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// program is one that runs outside every box. What could change what its names lead to could leave
// every box.
type program struct {
	// of says whose it is.
	of string
	// names are the paths by which it is started, or could be the next time.
	names []string
}

// programOf finds the program that a process runs: its file, and the name by which it was started.
func programOf(who string, pid int) (program, error) {
	file, err := os.Readlink(fmt.Sprintf("/proc/%d/exe", pid))
	if err != nil {
		return program{}, fmt.Errorf("which program %s runs cannot be read: %w", who, err)
	}
	// The kernel adds this when the file was replaced since. The next start takes what is at the place.
	file = strings.TrimSuffix(file, " (deleted)")
	name, err := startedAs(pid, file)
	if err != nil {
		return program{}, fmt.Errorf("by which name %s was started is not known: %w", who, err)
	}
	return program{of: who, names: []string{file, name}}, nil
}

// startedAs finds the path by which a process was started. A process can say anything of its name, so
// what it says counts only when it leads to the file that runs.
func startedAs(pid int, file string) (string, error) {
	root := fmt.Sprintf("/proc/%d/", pid)
	arguments, err := os.ReadFile(root + "cmdline")
	if err != nil {
		return "", err
	}
	said, _, _ := strings.Cut(string(arguments), "\x00")
	folder, err := os.Readlink(root + "cwd")
	if err != nil {
		return "", err
	}
	candidates := []string{said}
	if !strings.Contains(said, "/") {
		environment, err := os.ReadFile(root + "environ")
		if err != nil {
			return "", err
		}
		candidates = nil
		for entry := range strings.SplitSeq(string(environment), "\x00") {
			if path, ok := strings.CutPrefix(entry, "PATH="); ok {
				for _, in := range filepath.SplitList(path) {
					candidates = append(candidates, in+"/"+said)
				}
			}
		}
	}
	for _, name := range candidates {
		if !filepath.IsAbs(name) {
			name = folder + "/" + name
		}
		if real, err := filepath.EvalSymlinks(name); err == nil && real == file {
			return name, nil
		}
	}
	return "", fmt.Errorf("%q does not lead to %s", said, file)
}

// ownPrograms are this program, what it starts outside a box, and that of who started it. unknown says
// which of the first and the last is not known.
func ownPrograms(config Config) (programs []program, unknown error) {
	programs = []program{{of: "what the launcher starts itself", names: config.Maker.Programs()}}
	if config.Gateway != nil {
		programs = append(programs, program{of: "the gateway", names: []string{config.Gateway.Program()}})
	}
	pids := map[string]int{"the launcher": os.Getpid()}
	if config.Parent != 0 {
		pids["the command line"] = config.Parent
	}
	for who, pid := range pids {
		found, err := programOf(who, pid)
		if err != nil {
			unknown = errors.Join(unknown, err)
			continue
		}
		programs = append(programs, found)
	}
	return programs, unknown
}

// CoreRuns notes which program the core is.
func (l *service) CoreRuns(pid int) {
	core, err := programOf("the core", pid)
	l.coreMu.Lock()
	defer l.coreMu.Unlock()
	l.core, l.coreUnknown = &core, err
}

// outside are the programs outside every box. It fails when one is not known of a process that is there.
// A launcher that was started anew does not know the core until it connects; the folders were
// looked at with it when their plugin was started.
func (l *service) outside() ([]program, error) {
	l.coreMu.Lock()
	defer l.coreMu.Unlock()
	if err := errors.Join(l.unknown, l.coreUnknown); err != nil {
		return nil, fmt.Errorf("no box gets a folder to write in: %w", err)
	}
	if l.core == nil {
		return l.programs, nil
	}
	return append([]program{*l.core}, l.programs...), nil
}

// trail returns the places on the way that a name leads: each link, and at the end what the name is,
// or the first place at which nothing is. Whoever may write in the folder of one of them says what the
// name leads to. The folder of each has no link in it.
func trail(name string) ([]string, error) {
	var places []string
	at, left := "/", strings.Split(name, "/")
	for links := 0; len(left) > 0; {
		part := left[0]
		left = left[1:]
		switch part {
		case "", ".":
			continue
		case "..":
			// What it leads to depends on what is here.
			places = append(places, at)
			at = filepath.Dir(at)
			continue
		}
		next := filepath.Join(at, part)
		info, err := os.Lstat(next)
		if errors.Is(err, fs.ErrNotExist) {
			return append(places, next), nil
		}
		if err != nil {
			return nil, err
		}
		if info.Mode().Type() != fs.ModeSymlink {
			at = next
			continue
		}
		if links++; links > 40 {
			return nil, fmt.Errorf("%s: %w", name, unix.ELOOP)
		}
		to, err := os.Readlink(next)
		if err != nil {
			return nil, err
		}
		places = append(places, next)
		if filepath.IsAbs(to) {
			at = "/"
		}
		left = append(strings.Split(to, "/"), left...)
	}
	return append(places, at), nil
}

// leads reports whether whoever writes in f says what a name leads to.
func leads(f *os.File, name string) (bool, error) {
	places, err := trail(name)
	if err != nil {
		return false, err
	}
	for _, place := range places {
		holds, err := holds(f, filepath.Dir(place))
		if err != nil || holds {
			return holds, err
		}
	}
	return false, nil
}

// source is something of the machine that a box was given.
type source struct {
	path     string
	writable bool
}

// sourcesOf are what a plugin's box and those of its commands get of the machine.
func sourcesOf(start *launcherv1alpha1.StartPlugin) []source {
	var out []source
	for _, b := range []*corev1alpha1.Box{start.GetBox(), start.GetCommandBox()} {
		for _, folder := range b.GetFolders() {
			if folder.GetSource() != "" {
				out = append(out, source{path: folder.GetSource(), writable: folder.GetWritable()})
			}
		}
		for _, socket := range b.GetSockets() {
			out = append(out, source{path: socket.GetSource()})
		}
	}
	return out
}

// checkSources refuses a start with which one box could say what another one gets: by a link that it
// puts at the place of a folder or a socket that lies where it may write. The caller holds startMu.
func (l *service) checkSources(start *launcherv1alpha1.StartPlugin) error {
	all := sourcesOf(start)
	for name, others := range l.sources {
		if name != start.GetPlugin() {
			all = append(all, others...)
		}
	}
	for _, outer := range all {
		if !outer.writable {
			continue
		}
		f, err := l.wall.open(outer.path, false)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		for _, inner := range all {
			in, err := leads(f, inner.path)
			if err == nil && in {
				err = fmt.Errorf("%s leads through %s, where a box may write and so could put another folder at its place", inner.path, outer.path)
			}
			if err != nil {
				return errors.Join(err, f.Close())
			}
		}
		if err := f.Close(); err != nil {
			return err
		}
	}
	return nil
}
