package launcher

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
)

// bodyPrograms are the programs that a body runs outside every box. All bodies see them, for as long as
// the folder of the body is there: one that does not run now runs them at its next start.
type bodyPrograms struct {
	// Core stays that of the last core until the next one connects.
	Core   *program  `json:"core"`
	Others []program `json:"others"`
}

func (p bodyPrograms) all() []program {
	if p.Core == nil {
		return p.Others
	}
	return append([]program{*p.Core}, p.Others...)
}

func (m machine) programs() string { return filepath.Join(m.folder, "programs") }

func (m machine) readPrograms(body string) (bodyPrograms, error) {
	var out bodyPrograms
	path := filepath.Join(m.programs(), body)
	content, err := os.ReadFile(path)
	if err != nil {
		return out, err
	}
	if err := json.Unmarshal(content, &out); err != nil {
		return out, fmt.Errorf("the programs of a body, %s: %w", path, err)
	}
	return out, nil
}

// notePrograms changes what is known of a body's programs, unless a box of another body that runs could
// change one of them.
func (m machine) notePrograms(body string, change func(*bodyPrograms)) error {
	guard, err := m.guard()
	if err != nil {
		return err
	}
	defer guard.Close()
	programs, err := m.readPrograms(body)
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	change(&programs)
	if err := m.eachGiven(func(other *given) error {
		if other.Body == body {
			// The plugins of a body are looked at when they are started.
			return nil
		}
		return holdsProgram(other, body, programs)
	}); err != nil {
		return err
	}
	content, err := json.Marshal(programs)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(m.programs(), 0o700); err != nil {
		return err
	}
	return writeWhole(filepath.Join(m.programs(), body), content)
}

// checkPrograms refuses a folder to write in from which a box could change a program of another body.
func (m machine) checkPrograms(g *given) error {
	bodies, err := os.ReadDir(m.programs())
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	for _, body := range bodies {
		if body.Name() == g.Body {
			continue
		}
		if _, err := os.Stat(filepath.Join(filepath.Dir(m.folder), body.Name())); errors.Is(err, fs.ErrNotExist) {
			// The body was deleted.
			if err := os.Remove(filepath.Join(m.programs(), body.Name())); err != nil {
				return err
			}
			continue
		}
		programs, err := m.readPrograms(body.Name())
		if err != nil {
			return err
		}
		if err := holdsProgram(g, body.Name(), programs); err != nil {
			return err
		}
	}
	return nil
}

// holdsProgram says why a box of g could change a program of a body, nil when none can.
func holdsProgram(g *given, body string, programs bodyPrograms) error {
	for _, s := range g.Sources {
		if !s.Writable {
			continue
		}
		f, err := openWritten(s.Real)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		for _, program := range programs.all() {
			for _, name := range program.Names {
				in, err := leads(f, name)
				if err == nil && in {
					err = fmt.Errorf("%s, where a box of %s of %s may write, holds the program of %s of the body %s, or a link to it, and that runs in no box",
						s.Real, g.Plugin, g.Body, program.Of, body)
				}
				if err != nil {
					return errors.Join(err, f.Close())
				}
			}
		}
		if err := f.Close(); err != nil {
			return err
		}
	}
	return nil
}
