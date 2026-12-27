package socket

import (
	"fmt"
	"io"
	"net"
	"os"
	"syscall"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/pkg/sdk/frame"
)

// maxFiles is the most open files that come with one frame.
const maxFiles = 4

// reader reads frames and the open files that come with them.
type reader struct {
	conn  *net.UnixConn
	files []*os.File
}

// next reads a frame into m and returns the files that came with it. The caller closes them.
func (r *reader) next(m proto.Message) ([]*os.File, error) {
	err := frame.Read(r, m)
	files := r.files
	r.files = nil
	return files, err
}

// Read reads for frame.Read, which takes no byte of the next frame, and so no file of it.
func (r *reader) Read(p []byte) (int, error) {
	if len(p) == 0 {
		return 0, nil
	}
	space := make([]byte, syscall.CmsgSpace(4*maxFiles))
	n, control, flags, _, err := r.conn.ReadMsgUnix(p, space)
	if err != nil {
		return n, err
	}
	messages, err := syscall.ParseSocketControlMessage(space[:control])
	if err != nil {
		return n, fmt.Errorf("read open files: %w", err)
	}
	for _, message := range messages {
		numbers, err := syscall.ParseUnixRights(&message)
		if err != nil {
			return n, fmt.Errorf("read open files: %w", err)
		}
		for _, number := range numbers {
			syscall.CloseOnExec(number)
			r.files = append(r.files, os.NewFile(uintptr(number), "received"))
		}
	}
	if flags&syscall.MSG_CTRUNC != 0 {
		return n, fmt.Errorf("more than %d open files came with a frame", maxFiles)
	}
	if n == 0 {
		return 0, io.EOF
	}
	return n, nil
}
