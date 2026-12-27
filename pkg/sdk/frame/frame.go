// Package frame reads and writes the frames of the Plugin contract: a length of 4 bytes, big-endian,
// and that many bytes of protobuf.
package frame

import (
	"encoding/binary"
	"errors"
	"fmt"
	"io"

	"google.golang.org/protobuf/proto"
)

// MaxSize is the most bytes of one message.
const MaxSize = 16 * 1024 * 1024

// ErrTooLong is returned for a message over MaxSize. The connection it came on is of no more use.
var ErrTooLong = errors.New("frame over the limit of 16 MiB")

// Append adds a message to b as one frame.
func Append(b []byte, m proto.Message) ([]byte, error) {
	size := proto.Size(m)
	if size > MaxSize {
		return b, ErrTooLong
	}
	b = binary.BigEndian.AppendUint32(b, uint32(size))
	b, err := proto.MarshalOptions{UseCachedSize: true}.MarshalAppend(b, m)
	if err != nil {
		return b, fmt.Errorf("encode a frame: %w", err)
	}
	return b, nil
}

// Write sends a message as one frame, in one call of w.
func Write(w io.Writer, m proto.Message) error {
	b, err := Append(nil, m)
	if err != nil {
		return err
	}
	if _, err := w.Write(b); err != nil {
		return fmt.Errorf("write a frame: %w", err)
	}
	return nil
}

// Read reads the next frame into m. It returns io.EOF when the other side ended between two frames,
// and io.ErrUnexpectedEOF when it ended inside one.
func Read(r io.Reader, m proto.Message) error {
	var prefix [4]byte
	if _, err := io.ReadFull(r, prefix[:]); err != nil {
		return err
	}
	size := binary.BigEndian.Uint32(prefix[:])
	if size > MaxSize {
		return ErrTooLong
	}
	b := make([]byte, size)
	if _, err := io.ReadFull(r, b); err != nil {
		if errors.Is(err, io.EOF) {
			return io.ErrUnexpectedEOF
		}
		return err
	}
	if err := proto.Unmarshal(b, m); err != nil {
		return fmt.Errorf("decode a frame: %w", err)
	}
	return nil
}
