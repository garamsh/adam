//go:build unix

// Package descriptor sends and reads frames that carry open files beside them, as the core and the
// launcher do with StartPlugin.
package descriptor

import (
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"syscall"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/pkg/sdk/frame"
)

// MaxFiles is the most open files with one frame.
const MaxFiles = 4

// Write sends a message, and the open files with its first byte. The caller still owns the files.
func Write(conn *net.UnixConn, m proto.Message, files ...*os.File) error {
	b, err := frame.Append(nil, m)
	if err != nil {
		return err
	}
	if len(files) > MaxFiles {
		return fmt.Errorf("send %d open files: at most %d go with a frame", len(files), MaxFiles)
	}
	if len(files) > 0 {
		numbers := make([]int, len(files))
		for i, file := range files {
			numbers[i] = int(file.Fd())
		}
		n, _, err := conn.WriteMsgUnix(b, syscall.UnixRights(numbers...), nil)
		if err != nil {
			return fmt.Errorf("send open files: %w", err)
		}
		b = b[n:]
	}
	if _, err := conn.Write(b); err != nil {
		return fmt.Errorf("write a frame: %w", err)
	}
	return nil
}

// Reader reads frames, and the open files that came with them.
type Reader struct {
	conn  *net.UnixConn
	files []*os.File
}

// NewReader returns a reader. Nothing else may read from conn.
func NewReader(conn *net.UnixConn) *Reader { return &Reader{conn: conn} }

// Next reads the next frame into m, as frame.Read does.
func (r *Reader) Next(m proto.Message) error { return frame.Read(bytesOf{r}, m) }

// TakeFile returns the oldest open file that came and was not taken, or nil. The files come in the
// order of the messages they belong to. The caller closes it.
func (r *Reader) TakeFile() *os.File {
	if len(r.files) == 0 {
		return nil
	}
	file := r.files[0]
	r.files = r.files[1:]
	return file
}

type bytesOf struct{ r *Reader }

func (b bytesOf) Read(p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	space := make([]byte, syscall.CmsgSpace(4*MaxFiles))
	n, control, _, _, err := b.r.conn.ReadMsgUnix(p, space)
	if err != nil {
		return n, err
	}
	messages, err := syscall.ParseSocketControlMessage(space[:control])
	if err != nil {
		return n, fmt.Errorf("read open files: %w", err)
	}
	for _, message := range messages {
		numbers, err := syscall.ParseUnixRights(&message)
		if errors.Is(err, syscall.EINVAL) {
			continue
		}
		if err != nil {
			return n, fmt.Errorf("read open files: %w", err)
		}
		for _, number := range numbers {
			syscall.CloseOnExec(number)
			b.r.files = append(b.r.files, os.NewFile(uintptr(number), "inherited"))
		}
	}
	if n == 0 {
		return 0, io.EOF
	}
	return n, nil
}
