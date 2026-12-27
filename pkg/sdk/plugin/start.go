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
	"unicode/utf8"

	"golang.org/x/sys/unix"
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
type Key struct {
	// value is a function because fmt prints what is in a field that is not exported without asking
	// String.
	value func() string
}

func newKey(value string) *Key { return &Key{value: func() string { return value }} }

// Expose returns the key itself, for the header of a request.
func (k Key) Expose() string {
	if k.value == nil {
		return ""
	}
	return k.value()
}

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
	// Key is the key of a model's API, nil where the plugin has none.
	Key *Key
}

// Inherit takes the descriptors, once in a process. It fails when one of them is missing: whoever
// started the process broke the contract, and the plugin ends. No child process inherits them.
func Inherit() (*Inherited, error) {
	for number := mainDescriptor; number <= keyDescriptor; number++ {
		if err := look(number); err != nil {
			return nil, fmt.Errorf("descriptor %d %w", number, err)
		}
	}
	for number := mainDescriptor; number <= keyDescriptor; number++ {
		syscall.CloseOnExec(number)
	}
	in := &Inherited{Info: &pluginv1alpha1.StartInfo{}}
	data, err := read(infoDescriptor)
	if err != nil {
		return nil, fmt.Errorf("read the start info: %w", err)
	}
	if err := proto.Unmarshal(data, in.Info); err != nil {
		return nil, fmt.Errorf("read the start info: %w", err)
	}
	if data, err = read(keyDescriptor); err != nil {
		return nil, fmt.Errorf("read the key: %w", err)
	}
	if !utf8.Valid(data) {
		return nil, errors.New("read the key: it is not text")
	}
	if key := strings.TrimRight(string(data), "\r\n"); key != "" {
		in.Key = newKey(key)
	}
	if in.Main, err = socket(mainDescriptor); err != nil {
		return nil, fmt.Errorf("take the main socket: %w", err)
	}
	if in.Halt, err = socket(haltDescriptor); err != nil {
		return nil, fmt.Errorf("take the halt socket: %w", err)
	}
	return in, nil
}

// look makes sure that the number came from whoever started the process. Go's runtime opens files of
// its own at the first free numbers, so an open one may be the runtime's.
func look(number int) error {
	flags, err := unix.FcntlInt(uintptr(number), unix.F_GETFD, 0)
	if err != nil {
		return errors.New("was not inherited")
	}
	// What closes when a program is started did not come through one: this process opened it.
	if flags&unix.FD_CLOEXEC != 0 {
		return errors.New("was not inherited, and this process opened it")
	}
	var stat unix.Stat_t
	if err := unix.Fstat(number, &stat); err != nil {
		return errors.New("cannot be looked at")
	}
	isSocket := stat.Mode&unix.S_IFMT == unix.S_IFSOCK
	isFile := stat.Mode&unix.S_IFMT == unix.S_IFREG || stat.Mode&unix.S_IFMT == unix.S_IFIFO
	switch {
	case number <= haltDescriptor && !isSocket:
		return errors.New("is not a socket")
	case number > haltDescriptor && !isFile:
		return errors.New("is not a file to read to its end")
	}
	return nil
}

func read(number int) ([]byte, error) {
	file := os.NewFile(uintptr(number), "inherited")
	defer file.Close()
	return io.ReadAll(file)
}

func socket(number int) (net.Conn, error) {
	file := os.NewFile(uintptr(number), "inherited")
	defer file.Close()
	return net.FileConn(file)
}
