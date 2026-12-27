//go:build unix

package plugin

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"net"
	"syscall"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

// halts reads the halt socket in the goroutine of Next, so that a halt that came is seen at once and
// not when another goroutine has had its turn.
type halts struct {
	socket syscall.RawConn
	// ready gets a value while there is something to take, or once wait has ended.
	ready chan struct{}
	bytes []byte
}

func newHalts(socket net.Conn) (*halts, error) {
	conn, ok := socket.(syscall.Conn)
	if !ok {
		return nil, errors.New("the halt socket is not a socket of the system")
	}
	raw, err := conn.SyscallConn()
	if err != nil {
		return nil, fmt.Errorf("the halt socket: %w", err)
	}
	return &halts{socket: raw, ready: make(chan struct{})}, nil
}

// wait says when there is something to take, until closed is closed. It takes nothing itself.
func (h *halts) wait(closed <-chan struct{}) {
	for {
		err := h.socket.Read(func(fd uintptr) bool {
			_, _, err := again(func() (int, syscall.Sockaddr, error) {
				return syscall.Recvfrom(int(fd), make([]byte, 1), syscall.MSG_PEEK)
			})
			return !errors.Is(err, syscall.EAGAIN)
		})
		select {
		case h.ready <- struct{}{}:
		case <-closed:
			return
		}
		if err != nil {
			return
		}
	}
}

// take returns the next message that came, or nil. It does not wait. An error is
// final, since the bytes that led to it stay.
func (h *halts) take() (*pluginv1alpha1.HaltToPlugin, error) {
	for !h.whole() {
		more, err := h.read()
		if errors.Is(err, syscall.EAGAIN) {
			return nil, nil
		}
		if err != nil {
			return nil, coreLost(err)
		}
		h.bytes = append(h.bytes, more...)
	}
	from := bytes.NewReader(h.bytes)
	message := &pluginv1alpha1.HaltToPlugin{}
	if err := frame.Read(from, message); err != nil {
		return nil, coreLost(err)
	}
	h.bytes = h.bytes[len(h.bytes)-from.Len():]
	return message, nil
}

// whole says whether the bytes start with a whole frame, or with one that is too long.
func (h *halts) whole() bool {
	if len(h.bytes) < 4 {
		return false
	}
	size := binary.BigEndian.Uint32(h.bytes)
	return size > frame.MaxSize || uint64(len(h.bytes)) >= 4+uint64(size)
}

func (h *halts) read() ([]byte, error) {
	b := make([]byte, 4096)
	var n int
	var err error
	// Control, since Read waits for the one that wait is in.
	if closed := h.socket.Control(func(fd uintptr) {
		n, _, err = again(func() (int, syscall.Sockaddr, error) { return syscall.Recvfrom(int(fd), b, 0) })
	}); closed != nil {
		return nil, closed
	}
	switch {
	case err != nil:
		return nil, err
	case n > 0:
		return b[:n], nil
	case len(h.bytes) > 0:
		return nil, io.ErrUnexpectedEOF
	default:
		return nil, io.EOF
	}
}

// again calls until no signal interrupts it.
func again(call func() (int, syscall.Sockaddr, error)) (int, syscall.Sockaddr, error) {
	for {
		n, from, err := call()
		if !errors.Is(err, syscall.EINTR) {
			return n, from, err
		}
	}
}
