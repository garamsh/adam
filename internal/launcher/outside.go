package launcher

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/sys/unix"
)

// program is one that runs outside every box. What could change what its names lead to could leave
// every box.
type program struct {
	// Of says whose it is.
	Of string `json:"of"`
	// Names are the paths by which it is started, or could be the next time.
	Names []string `json:"names"`
}

// programOf finds the program that a process runs: its file, and the name by which it was started. When
// it fails for want of the name, the file is there.
func programOf(who string, pid int) (program, error) {
	file, err := os.Readlink(fmt.Sprintf("/proc/%d/exe", pid))
	if err != nil {
		return program{}, fmt.Errorf("which program %s runs cannot be read: %w", who, err)
	}
	// The kernel adds this when the file was replaced since. The next start takes what is at the place.
	file = strings.TrimSuffix(file, " (deleted)")
	name, err := startedAs(pid, file)
	if err != nil {
		return program{Of: who, Names: []string{file}}, fmt.Errorf("by which name %s was started is not known: %w", who, err)
	}
	return program{Of: who, Names: []string{file, name}}, nil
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
	programs = []program{{Of: "what the launcher starts itself", Names: config.Maker.Programs()}}
	if config.Gateway != nil {
		programs = append(programs, program{Of: "the gateway", Names: []string{config.Gateway.Program()}})
	}
	pids := map[string]int{"the launcher": os.Getpid()}
	if config.Parent != 0 {
		pids["the command line"] = config.Parent
	}
	for who, pid := range pids {
		found, err := programOf(who, pid)
		if err != nil {
			unknown = errors.Join(unknown, err)
			if len(found.Names) == 0 {
				continue
			}
		}
		programs = append(programs, found)
	}
	return programs, unknown
}

func (l *service) CoreRuns(pid int) error {
	core, err := programOf("the core", pid)
	l.coreMu.Lock()
	l.core, l.coreUnknown = &core, err
	l.coreMu.Unlock()
	return l.machine.notePrograms(filepath.Base(l.body), func(p *bodyPrograms) { p.Core = &core })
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

// step is one place on the way that a name leads.
type step struct {
	path string
	// link says that what is there is one.
	link bool
}

// trail returns the places on the way that a name leads: each link, and at the end what the name is,
// or the first place at which nothing is. Whoever may write in the folder of one of them says what the
// name leads to. The folder of each has no link in it.
func trail(name string) ([]step, error) {
	var steps []step
	at, left := "/", strings.Split(name, "/")
	for links := 0; len(left) > 0; {
		part := left[0]
		left = left[1:]
		switch part {
		case "", ".":
			continue
		case "..":
			// What it leads to depends on what is here.
			steps = append(steps, step{path: at})
			at = filepath.Dir(at)
			continue
		}
		next := filepath.Join(at, part)
		info, err := os.Lstat(next)
		if errors.Is(err, fs.ErrNotExist) || errors.Is(err, unix.ENOTDIR) {
			return append(steps, step{path: next}), nil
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
		steps = append(steps, step{path: next, link: true})
		if filepath.IsAbs(to) {
			at = "/"
		}
		left = append(strings.Split(to, "/"), left...)
	}
	return append(steps, step{path: at}), nil
}

// leads reports whether whoever writes in f says what a name leads to.
func leads(f *os.File, name string) (bool, error) {
	in, err := stepIn(f, name, func(step) bool { return true })
	return in != "", err
}

// linkIn returns the first link in f that a name passes, empty when it passes none.
func linkIn(f *os.File, name string) (string, error) {
	return stepIn(f, name, func(s step) bool { return s.link })
}

func stepIn(f *os.File, name string, counts func(step) bool) (string, error) {
	steps, err := trail(name)
	if err != nil {
		return "", err
	}
	for _, s := range steps {
		if !counts(s) {
			continue
		}
		in, err := holds(f, filepath.Dir(s.path))
		if err != nil {
			return "", err
		}
		if in {
			return s.path, nil
		}
	}
	return "", nil
}
