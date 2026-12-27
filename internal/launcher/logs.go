package launcher

import (
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"

	"github.com/garamsh/adam/internal/launcher/stop"
)

// maxLog is the size after which a log is begun anew.
const maxLog = 16 << 20

func (l *service) openLog(plugin string) (*os.File, error) {
	return os.OpenFile(filepath.Join(l.at.logs(), plugin+".log"), os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
}

// trimLogs begins each plugin's log anew that is too long, and keeps the end of it beside it.
func (l *service) trimLogs() error {
	entries, err := os.ReadDir(l.at.logs())
	if err != nil {
		return err
	}
	var failed error
	for _, entry := range entries {
		plugin, ok := strings.CutSuffix(entry.Name(), ".log")
		// The core's and the launcher's are kept by whoever opened them. No plugin has these names.
		if !ok || plugin == "core" || plugin == "launcher" {
			continue
		}
		if err := trimLog(filepath.Join(l.at.logs(), entry.Name())); err != nil {
			failed = errors.Join(failed, fmt.Errorf("the log of %s: %w", plugin, err))
		}
	}
	return failed
}

func trimLog(path string) error {
	f, err := os.OpenFile(path, os.O_RDWR, 0)
	if err != nil {
		return err
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil || info.Size() <= maxLog {
		return err
	}
	stop.At("log.before")
	defer stop.At("log.after")
	old, err := os.OpenFile(path+".1", os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	// Never more than the limit: the plugin has the file open and may have made it as long as it likes.
	_, err = io.Copy(old, io.NewSectionReader(f, info.Size()-maxLog, maxLog))
	// A log that could not be kept is emptied all the same, since what it has to hold is the limit.
	return errors.Join(err, old.Close(), f.Truncate(0))
}
