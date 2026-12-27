package cli

import (
	"fmt"
	"io"
	"os"
)

// openLog opens a log for appending, so that emptying it does not leave a hole.
func openLog(path string) (*os.File, error) {
	return os.OpenFile(path, os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
}

// trimLog copies a log that has passed limit to the same name with `.1` and empties it
// (docs/architecture/plugins.md, "Logs").
func trimLog(path string, limit int64) error {
	info, err := os.Stat(path)
	if err != nil || info.Size() <= limit {
		return err
	}
	from, err := os.Open(path)
	if err != nil {
		return err
	}
	defer from.Close()
	to, err := os.OpenFile(path+".1", os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	_, err = io.Copy(to, from)
	if closed := to.Close(); err == nil {
		err = closed
	}
	// Emptied also when the copy failed: on a full disk the log must not go on growing.
	if truncated := os.Truncate(path, 0); err == nil {
		err = truncated
	}
	if err != nil {
		return fmt.Errorf("move the log %s aside: %w", path, err)
	}
	return nil
}
