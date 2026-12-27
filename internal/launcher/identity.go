package launcher

import (
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"

	"github.com/garamsh/adam/internal/launcher/stop"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// ownMark returns the random mark on the disk that holds the boxes' names, and makes it once.
func (l *service) ownMark() ([]byte, error) {
	b, err := os.ReadFile(l.at.mark())
	if errors.Is(err, fs.ErrNotExist) {
		b = make([]byte, 16)
		if _, err := rand.Read(b); err != nil {
			return nil, err
		}
		stop.At("machine-mark.before")
		err := writeWhole(l.at.mark(), b)
		stop.At("machine-mark.after")
		return b, err
	}
	if err == nil && len(b) != 16 {
		return nil, fmt.Errorf("%s does not hold 16 bytes", l.at.mark())
	}
	return b, err
}

// makeAgentFolder makes the folder that is made for the agent. It has a new identity each time it is
// made.
func (l *service) makeAgentFolder() error {
	l.agentMu.Lock()
	defer l.agentMu.Unlock()
	if _, err := os.Stat(l.at.made()); err == nil {
		if _, err := os.Stat(l.at.madeID()); err == nil {
			return nil
		}
	}
	id := make([]byte, 16)
	if _, err := rand.Read(id); err != nil {
		return err
	}
	// The identity is there before the folder is, so a crash between the two leaves no folder under an
	// old one.
	stop.At("folder-identity.before")
	if err := writeWhole(l.at.madeID(), []byte(hex.EncodeToString(id))); err != nil {
		return err
	}
	stop.At("folder-identity.after")
	err := os.MkdirAll(l.at.made(), 0o700)
	stop.At("folder.after")
	return err
}

// Unit says what the connection that may open boxes registers.
func (l *service) Unit() (*launcherv1alpha1.Unit, error) {
	rules, err := l.commandRules()
	if err != nil {
		return nil, err
	}
	first := rules.GetFolders()[0]
	unit := &launcherv1alpha1.Unit{
		Identity: &corev1alpha1.Identity{Mark: l.mark}, Folder: first.GetTarget(), Outputs: outputsTarget,
	}
	for _, folder := range rules.GetFolders() {
		unit.Folders = append(unit.Folders, &launcherv1alpha1.UnitFolder{Target: folder.GetTarget(), Writable: folder.GetWritable()})
	}
	if first.GetSource() == "" {
		if err := l.makeAgentFolder(); err != nil {
			return nil, err
		}
		id, err := os.ReadFile(l.at.madeID())
		if err != nil {
			return nil, err
		}
		unit.Identity.Own = string(id)
	}
	return unit, nil
}

// writeWhole brings a small file to the disk, whole or not at all.
func writeWhole(path string, content []byte) error {
	f, err := os.CreateTemp(filepath.Dir(path), "new-")
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	_, err = f.Write(content)
	if err := errors.Join(err, f.Sync(), f.Close()); err != nil {
		return err
	}
	if err := os.Rename(f.Name(), path); err != nil {
		return err
	}
	return syncFolder(filepath.Dir(path))
}

func syncFolder(path string) error {
	dir, err := os.Open(path)
	if err != nil {
		return err
	}
	return errors.Join(dir.Sync(), dir.Close())
}
