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
	limit uint32
	// inFrame says that a part of a frame was read.
	inFrame bool
	files   []*os.File
}

// NewReader returns a reader. Nothing else may read from conn.
func NewReader(conn *net.UnixConn) *Reader { return &Reader{conn: conn, limit: frame.MaxSize} }

// Limit sets the most bytes of the messages from now on. At first it is frame.MaxSize.
func (r *Reader) Limit(limit uint32) { r.limit = limit }

// Next reads the next frame into m, as frame.Read does, and returns the open files that came with it.
// The caller closes them. After an error the connection is closed.
func (r *Reader) Next(m proto.Message) ([]*os.File, error) {
	r.inFrame = false
	// frame.ReadAtMost asks for no more than the frame, so open files that come are this frame's.
	err := frame.ReadAtMost(bytesOf{r}, m, r.limit)
	files := r.files
	r.files = nil
	if err != nil {
		for _, file := range files {
			_ = file.Close()
		}
		_ = r.conn.Close()
		return nil, err
	}
	return files, nil
}

type bytesOf struct{ r *Reader }

func (b bytesOf) Read(p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	space := make([]byte, syscall.CmsgSpace(4*MaxFiles))
	n, control, flags, _, err := b.r.conn.ReadMsgUnix(p, space)
	if err != nil {
		return 0, err
	}
	messages, err := syscall.ParseSocketControlMessage(space[:control])
	if err != nil {
		return 0, fmt.Errorf("read open files: %w", err)
	}
	came := false
	for _, message := range messages {
		numbers, err := syscall.ParseUnixRights(&message)
		if errors.Is(err, syscall.EINVAL) {
			continue
		}
		if err != nil {
			return 0, fmt.Errorf("read open files: %w", err)
		}
		for _, number := range numbers {
			b.r.files = append(b.r.files, os.NewFile(uintptr(number), "received"))
			came = true
		}
	}
	switch {
	case flags&syscall.MSG_CTRUNC != 0:
		return 0, errors.New("open files were lost on the way: too many came, or this process has no room")
	case came && b.r.inFrame:
		return 0, errors.New("open files came inside a frame")
	case n == 0:
		return 0, io.EOF
	}
	b.r.inFrame = true
	return n, nil
}
