package box

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"os"
	"runtime"

	"golang.org/x/sys/unix"
)

// families are the kinds of sockets a box of its own network may make. Those of the network lead only to its own loopback.
// Others, such as that of the machine's virtual machines, are not all kept apart by a network namespace.
var families = []uint32{unix.AF_UNIX, unix.AF_INET, unix.AF_INET6, unix.AF_NETLINK}

// Filter is the program that the kernel asks at each system call of a box, its supervisor included.
//
//   - No keyrings: the one of the user belongs to every process of that user, in whatever namespace.
//   - No io_uring: it makes sockets without the system call that is looked at here.
//   - No system calls of another architecture, such as those of 32-bit programs, which have numbers of
//     their own.
//   - No limits of another process: its supervisor would take them too, and could not tell the end.
//   - No sockets but those of allowed, and none of the calls in also.
func Filter(allowed, also []uint32) ([]unix.SockFilter, error) {
	architecture, ok := map[string]uint32{"amd64": unix.AUDIT_ARCH_X86_64, "arm64": unix.AUDIT_ARCH_AARCH64}[runtime.GOARCH]
	if !ok {
		return nil, fmt.Errorf("no box is made on %s", runtime.GOARCH)
	}
	const (
		load     = unix.BPF_LD | unix.BPF_W | unix.BPF_ABS
		equal    = unix.BPF_JMP | unix.BPF_JEQ | unix.BPF_K
		atLeast  = unix.BPF_JMP | unix.BPF_JGE | unix.BPF_K
		decide   = unix.BPF_RET | unix.BPF_K
		number   = 0 // the places in the kernel's struct seccomp_data
		platform = 4
		// first is the lower half of the first argument, on machines with the lowest byte first.
		first = 16
		// x32 begins the numbers of a second set of system calls on amd64, and none on arm64 is so high.
		x32 = 0x40000000
	)
	refuse := func(errno unix.Errno) unix.SockFilter {
		return unix.SockFilter{Code: decide, K: unix.SECCOMP_RET_ERRNO | uint32(errno)}
	}
	missing := refuse(unix.ENOSYS)
	out := []unix.SockFilter{
		{Code: load, K: platform},
		{Code: equal, K: architecture, Jt: 1}, missing,
		{Code: load, K: number},
		{Code: atLeast, K: x32, Jf: 1}, missing,
	}
	for _, call := range append([]uint32{
		unix.SYS_KEYCTL, unix.SYS_ADD_KEY, unix.SYS_REQUEST_KEY,
		unix.SYS_IO_URING_SETUP, unix.SYS_IO_URING_ENTER, unix.SYS_IO_URING_REGISTER,
	}, also...) {
		out = append(out, unix.SockFilter{Code: equal, K: call, Jf: 1}, missing)
	}
	allow := unix.SockFilter{Code: decide, K: unix.SECCOMP_RET_ALLOW}
	out = append(out,
		unix.SockFilter{Code: equal, K: unix.SYS_PRLIMIT64, Jf: 4}, unix.SockFilter{Code: load, K: first},
		unix.SockFilter{Code: equal, K: 0, Jf: 1}, allow, refuse(unix.EPERM))
	out = append(out, unix.SockFilter{Code: equal, K: unix.SYS_SOCKET, Jt: 2}, unix.SockFilter{Code: equal, K: unix.SYS_SOCKETPAIR, Jt: 1}, allow, unix.SockFilter{Code: load, K: first})
	for _, family := range allowed {
		out = append(out, unix.SockFilter{Code: equal, K: family, Jf: 1}, allow)
	}
	return append(out, refuse(unix.EAFNOSUPPORT)), nil
}

// filterFile is the filter as bubblewrap reads it.
func filterFile() (*os.File, error) {
	program, err := Filter(families, nil)
	if err != nil {
		return nil, err
	}
	var content bytes.Buffer
	if err := binary.Write(&content, binary.NativeEndian, program); err != nil {
		return nil, err
	}
	return Memory(content.Bytes())
}
