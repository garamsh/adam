//go:build unix

package plugin

import (
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"strings"
	"syscall"

	"google.golang.org/protobuf/proto"

	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
)

// The descriptors a plugin inherits (adam/plugin/v1alpha1/start.proto).
const (
	mainDescriptor = 3
	haltDescriptor = 4
	infoDescriptor = 5
	keyDescriptor  = 6
)

// Key is the key of a model's API. It is not printed by fmt or slog.
type Key struct{ value string }

// Expose returns the key itself, for the header of a request.
func (k Key) Expose() string { return k.value }

// String hides the key.
func (k Key) String() string { return "Key(..)" }

// GoString hides the key.
func (k Key) GoString() string { return "Key(..)" }

// Inherited is what the process was given when it was started.
type Inherited struct {
	// Main is the main socket.
	Main net.Conn
	// Halt is the halt socket.
	Halt net.Conn
	// Info is what the spec says for this plugin.
	Info *pluginv1alpha1.StartInfo
	// Key is nil where the plugin has none.
	Key *Key
}

// Inherit takes the descriptors. A plugin calls it once, first of all in main. No child process
// inherits them.
func Inherit() (*Inherited, error) {
	// Go's runtime opens descriptors of its own only above those that were inherited.
	for number := mainDescriptor; number <= keyDescriptor; number++ {
		syscall.CloseOnExec(number)
	}
	data, err := read(infoDescriptor)
	if err != nil {
		return nil, fmt.Errorf("read the start info: %w", err)
	}
	in := &Inherited{Info: &pluginv1alpha1.StartInfo{}}
	if err := proto.Unmarshal(data, in.Info); err != nil {
		return nil, fmt.Errorf("read the start info: %w", err)
	}
	// A socket or an epoll descriptor of the runtime may stand at this number in a plugin without a
	// key, so only what can be a file of the launcher is taken.
	if in.Info.GetBrain() != nil {
		key, err := read(keyDescriptor)
		switch {
		case err == nil:
			in.Key = &Key{strings.TrimRight(string(key), "\r\n")}
		case !errors.Is(err, syscall.EBADF):
			return nil, errors.New("read the key: the descriptor cannot be read")
		}
	}
	if in.Main, err = socket(mainDescriptor); err != nil {
		return nil, fmt.Errorf("take the main socket: %w", err)
	}
	if in.Halt, err = socket(haltDescriptor); err != nil {
		return nil, fmt.Errorf("take the halt socket: %w", err)
	}
	return in, nil
}

func read(number int) ([]byte, error) {
	var stat syscall.Stat_t
	if err := syscall.Fstat(number, &stat); err != nil {
		return nil, err
	}
	file := os.NewFile(uintptr(number), "inherited")
	defer file.Close()
	return io.ReadAll(file)
}

func socket(number int) (net.Conn, error) {
	file := os.NewFile(uintptr(number), "inherited")
	defer file.Close()
	return net.FileConn(file)
}
