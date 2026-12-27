package launcher

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

// Program is one that runs outside every box. What could change its file could leave every box.
type Program struct {
	// Of says whose it is.
	Of string
	// Path has no link in it.
	Path string
}

// ProgramOf finds the program that a process runs.
func ProgramOf(who string, pid int) (Program, error) {
	path, err := os.Readlink(fmt.Sprintf("/proc/%d/exe", pid))
	if err != nil {
		return Program{}, fmt.Errorf("which program %s runs cannot be read: %w", who, err)
	}
	// The kernel adds this when the file was replaced since. The next start takes what is at the place.
	return Program{Of: who, Path: strings.TrimSuffix(path, " (deleted)")}, nil
}

// ownPrograms are this program and those it starts outside a box.
func ownPrograms(config Config) ([]Program, error) {
	self, err := ProgramOf("the launcher", os.Getpid())
	if err != nil {
		return nil, err
	}
	out := append([]Program{self}, config.Programs...)
	tools := config.Maker.Programs()
	if config.Gateway != nil {
		tools = append(tools, config.Gateway.Program())
	}
	for _, path := range tools {
		if path, err = filepath.EvalSymlinks(path); err != nil {
			return nil, err
		}
		out = append(out, Program{Of: "the launcher's tool " + filepath.Base(path), Path: path})
	}
	return out, nil
}

// CoreRuns notes which program the core is.
func (l *service) CoreRuns(pid int) {
	core, err := ProgramOf("the core", pid)
	l.coreMu.Lock()
	defer l.coreMu.Unlock()
	l.core, l.coreUnknown = &core, err
}

// outside are the programs outside every box. It fails when the core is there and its program cannot be
// read. A launcher that was started anew does not know the core until it connects; the folders were
// looked at with it when their plugin was started.
func (l *service) outside() ([]Program, error) {
	l.coreMu.Lock()
	defer l.coreMu.Unlock()
	if l.coreUnknown != nil {
		return nil, fmt.Errorf("no box gets a folder to write in: %w", l.coreUnknown)
	}
	if l.core == nil {
		return l.programs, nil
	}
	return append([]Program{*l.core}, l.programs...), nil
}
