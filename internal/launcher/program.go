package launcher

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"syscall"

	"github.com/garamsh/adam/internal/launcher/stop"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
)

// program returns the plugin's executable from the launcher's own store, where nobody changes it
// between the look at its digest and its start.
func (l *service) program(p *corev1alpha1.Program) (*os.File, error) {
	if !filepath.IsAbs(p.GetPath()) || filepath.Clean(p.GetPath()) != p.GetPath() {
		return nil, fmt.Errorf("%q is not a clean absolute path of a program", p.GetPath())
	}
	if len(p.GetDigest()) != sha256.Size {
		return nil, errors.New("the program has no digest, and the launcher starts nothing without one")
	}
	stored := filepath.Join(l.at.programs(), hex.EncodeToString(p.GetDigest()))
	if f, err := openVerified(stored, p.GetDigest()); err == nil {
		return f, nil
	} else if !errors.Is(err, fs.ErrNotExist) {
		if err := os.Remove(stored); err != nil {
			return nil, err
		}
	}
	stop.At("program.before")
	if err := store(p.GetPath(), stored, p.GetDigest()); err != nil {
		return nil, err
	}
	stop.At("program.after")
	return openVerified(stored, p.GetDigest())
}

func store(path, stored string, digest []byte) error {
	from, err := os.Open(path)
	if err != nil {
		return err
	}
	defer from.Close()
	// Linux starts no program that is open for writing, and a process that starts meanwhile has the copy open
	// until it runs its own program. So none starts until the copy is closed.
	syscall.ForkLock.RLock()
	defer syscall.ForkLock.RUnlock()
	to, err := os.CreateTemp(filepath.Dir(stored), "new-")
	if err != nil {
		return err
	}
	defer os.Remove(to.Name())
	hash := sha256.New()
	_, err = io.Copy(io.MultiWriter(to, hash), from)
	if err := errors.Join(err, to.Chmod(0o500), to.Close()); err != nil {
		return fmt.Errorf("copy the program: %w", err)
	}
	if !bytes.Equal(hash.Sum(nil), digest) {
		return fmt.Errorf("%s has another digest than the one it is to be started by", path)
	}
	return os.Rename(to.Name(), stored)
}

func openVerified(path string, digest []byte) (*os.File, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	hash := sha256.New()
	if _, err := io.Copy(hash, f); err != nil {
		return nil, errors.Join(err, f.Close())
	}
	if !bytes.Equal(hash.Sum(nil), digest) {
		return nil, errors.Join(errors.New("a stored program was changed"), f.Close())
	}
	return f, nil
}

// dropPrograms removes the stored programs that no plugin of the body was started with last.
func (l *service) dropPrograms(used map[string]bool) error {
	entries, err := os.ReadDir(l.at.programs())
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if !used[entry.Name()] {
			if err := os.Remove(filepath.Join(l.at.programs(), entry.Name())); err != nil {
				return err
			}
		}
	}
	return nil
}
