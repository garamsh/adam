package wrapper_test

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"math"
	"net"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"
	"unsafe"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/cluster"
	"github.com/garamsh/adam/internal/wrapper"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

// TestMain lets the test binary be the wrapper of a container, as adam-wrapper is, and a plugin in one.
func TestMain(m *testing.M) {
	if len(os.Args) > 1 {
		switch os.Args[1] {
		case wrapper.Verb:
			os.Exit(wrapper.Enter())
		case "wrapper":
			config := wrapper.Config{Keys: map[string]string{}, Log: slog.New(slog.NewTextHandler(os.Stderr, nil))}
			for i := 2; i+1 < len(os.Args); i += 2 {
				value := os.Args[i+1]
				switch os.Args[i] {
				case "--plugin":
					config.Plugin = value
				case "--socket":
					config.Socket = value
				case "--gateway":
					config.Gateway = value
				case "--ca":
					config.CA = value
				case "--shut-out":
					patience, _ := time.ParseDuration(value)
					wrapper.SetShutOut(patience)
				case "--image":
					wrapper.AddImage(strings.Split(value, ","))
				case "--key":
					name, path, _ := strings.Cut(value, "=")
					config.Keys[name] = path
				}
			}
			ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGTERM)
			defer stop()
			if err := wrapper.Run(ctx, config); err != nil {
				fmt.Fprintln(os.Stderr, "the wrapper:", err)
				os.Exit(1)
			}
			os.Exit(0)
		case "hold":
			// The containers of a cluster test wait here for their files.
			time.Sleep(time.Hour)
		case "probe":
			// The main socket, or the output where no wrapper started it.
			to := os.NewFile(3, "main")
			if os.Getenv("PROBE_OUTPUT") != "" {
				to = os.Stdout
			}
			probe(to, os.Args[2], os.Args[3:])
			os.Exit(7)
		}
	}
	os.Exit(m.Run())
}

// crowd is how many processes a neighbour in the Pod starts, more than a plugin of these tests has.
const crowd = 100

func probe(to *os.File, name string, args []string) {
	say := func(format string, args ...any) { fmt.Fprintf(to, format+"\n", args...) }
	switch name {
	case "environment":
		environment := os.Environ()
		slices.Sort(environment)
		for _, entry := range environment {
			say("%s", entry)
		}
	case "descriptors":
		// Read whole, so that the folder it reads is not open any more when it looks at each.
		entries, _ := os.ReadDir("/proc/self/fd")
		for _, entry := range entries {
			if link, err := os.Readlink("/proc/self/fd/" + entry.Name()); err == nil && !strings.Contains(link, "anon_inode") && !strings.HasPrefix(link, "/proc/") {
				kind, _, _ := strings.Cut(link, ":")
				say("%s %s", entry.Name(), kind)
			}
		}
	case "key":
		key, err := io.ReadAll(os.NewFile(6, "key"))
		say("%s %v", key, err)
	case "info":
		info, err := io.ReadAll(os.NewFile(5, "info"))
		say("%q %v", info, err)
	case "reach":
		for _, line := range reach(args[0]) {
			say("%s", line)
		}
	case "temporary":
		entries, err := os.ReadDir("/tmp")
		// A folder without the right to write, and a link out of /tmp.
		say("%d %v", len(entries), errors.Join(err, os.MkdirAll("/tmp/left/behind", 0o700),
			os.Symlink(workPath, "/tmp/left/link"), os.Chmod("/tmp/left/behind", 0), os.Chmod("/tmp/left", 0o555)))
	case "guarded":
		// The kernel gives the files of a process that keeps its memory to itself to root.
		var first unix.Stat_t
		err := unix.Stat("/proc/1/environ", &first)
		say("the first process is open to its user: %t %v", int(first.Uid) == os.Getuid(), err)
		status, err := os.ReadFile("/proc/self/status")
		for line := range strings.Lines(string(status)) {
			if name, value, _ := strings.Cut(line, ":"); name == "CapPrm" || name == "CapEff" || name == "CapAmb" {
				say("%s has rights: %t %v", name, strings.Trim(strings.TrimSpace(value), "0") != "", err)
			}
		}
	case "stubborn":
		signal.Ignore(syscall.SIGTERM)
		// A child that left the group and holds the main socket too.
		child := exec.Command("/proc/self/exe", "probe", "sleep")
		child.ExtraFiles = []*os.File{to}
		child.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
		if err := child.Start(); err != nil {
			say("%v", err)
			return
		}
		say("ready")
		_ = syscall.Kill(syscall.Getpid(), syscall.SIGSTOP)
		time.Sleep(time.Hour)
	case "leave":
		child := exec.Command("/proc/self/exe", "probe", "sleep")
		child.ExtraFiles = []*os.File{to}
		child.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
		say("%v", child.Start())
	case "limit":
		var is unix.Rlimit
		err := unix.Getrlimit(unix.RLIMIT_NPROC, &is)
		say("at most %d, and never more than %d %v", is.Cur, is.Max, err)
		say("raised: %t", unix.Setrlimit(unix.RLIMIT_NPROC, &unix.Rlimit{Cur: is.Max + 1, Max: is.Max + 1}) == nil)
	case "room":
		// The kernel counts what runs as this user when it looks at the limit.
		err := unix.Setrlimit(unix.RLIMIT_NPROC, &unix.Rlimit{Cur: crowd, Max: crowd})
		say("%v", errors.Join(err, exec.Command("/bin/sh", "-c", "exit 0").Run()))
	case "share":
		for range crowd {
			if err := exec.Command("/bin/sleep", "3600").Start(); err != nil {
				say("%v", err)
				return
			}
		}
		// What a neighbour in the Pod could be reached by.
		listener, err := net.Listen("unix", args[0])
		if err != nil {
			say("%v", err)
			return
		}
		go func() {
			for {
				if _, err := listener.Accept(); err != nil {
					return
				}
			}
		}()
		say("ready")
		time.Sleep(time.Hour)
	case "offer":
		// What a plugin makes where it may write, for a neighbour to look for.
		for _, folder := range []string{workPath, "/tmp"} {
			if err := os.WriteFile(folder+"/made", nil, 0o666); err != nil {
				say("%v", err)
			}
			listener, err := net.Listen("unix", folder+"/made.sock")
			if err != nil {
				say("%v", err)
				continue
			}
			defer listener.Close()
		}
		for _, line := range seek() {
			say("%s", line)
		}
		say("ready")
		time.Sleep(time.Hour)
	case "seek":
		for _, line := range seek() {
			say("%s", line)
		}
	case "sleep":
		signal.Ignore(syscall.SIGTERM)
		time.Sleep(time.Hour)
	case "wait":
		say("ready")
		_, _ = io.Copy(io.Discard, to)
	case "pretend":
		socket := launcherAt + "/" + cluster.SocketName
		_, err := os.ReadFile(launcherAt + "/" + cluster.TokenName)
		say("token: %t", err == nil)
		say("mode: %t", os.Chmod(socket, 0) == nil)
		hello := &launcherv1alpha1.WrapperToLauncher{Message: &launcherv1alpha1.WrapperToLauncher_Hello{
			Hello: &launcherv1alpha1.WrapperHello{Plugin: "hands", Token: args[0]},
		}}
		conn, err := net.Dial("unix", socket)
		if err != nil {
			say("%v", err)
			return
		}
		_ = frame.Write(conn, hello)
		answer, _ := io.ReadAll(conn)
		say("answered: %t", len(answer) > 0)
		// From now on it is at the socket all the time, and faster than its wrapper. Every other
		// connection says nothing.
		for i := range 8 {
			go func() {
				var open []net.Conn
				for {
					conn, err := net.Dial("unix", socket)
					if err != nil {
						continue
					}
					if i%2 == 0 {
						_ = frame.Write(conn, hello)
					}
					if open = append(open, conn); len(open) > 32 {
						_ = open[0].Close()
						open = open[1:]
					}
				}
			}()
		}
		time.Sleep(time.Hour)
	}
}

// seek tries what the plugin hands has at the places where its container has it, and says of each whether it
// was reached.
func seek() []string {
	var out []string
	say := func(what string, reached bool) {
		result := "no"
		if reached {
			result = "yes"
		}
		out = append(out, what+": "+result)
	}
	connects := func(path string) bool {
		conn, err := net.Dial("unix", path)
		if err == nil {
			_ = conn.Close()
		}
		return err == nil
	}
	reads := func(path string) bool {
		_, err := os.ReadFile(path)
		return err == nil
	}
	say("its gateway", connects(gatewayPath))
	say("the socket of its spec", connects("/run/adam/sockets/node"))
	say("a socket in its folder", connects(workPath+"/made.sock"))
	say("a socket in its /tmp", connects("/tmp/made.sock"))
	say("the file of its key", reads(keyPath))
	say("the folder it reads", reads(readPath+"/file"))
	say("a file in its folder", reads(workPath+"/made"))
	say("a file in its /tmp", reads("/tmp/made"))

	processes, _ := filepath.Glob("/proc/[0-9]*/cmdline")
	say("its processes", slices.ContainsFunc(processes, func(path string) bool {
		line, _ := os.ReadFile(path)
		return bytes.Contains(line, []byte("hands"))
	}))
	return out
}

// reach tries what the containers of a Pod share or a container holds, and says how each went. abstract is a
// socket of another container.
func reach(abstract string) []string {
	var out []string
	try := func(what string, err error) {
		result := "yes"
		if err != nil {
			result = "no"
		}
		out = append(out, what+": "+result)
	}
	open := func(what, path string, flags int) {
		f, err := os.OpenFile(path, flags, 0o600)
		if err == nil {
			_ = f.Close()
		}
		try(what, err)
	}
	socket := func(what string, family, kind int) {
		fd, err := unix.Socket(family, kind, 0)
		if err == nil {
			_ = unix.Close(fd)
		}
		try(what, err)
	}
	socket("IPv4", unix.AF_INET, unix.SOCK_STREAM)
	socket("IPv4 datagram", unix.AF_INET, unix.SOCK_DGRAM)
	socket("IPv6", unix.AF_INET6, unix.SOCK_STREAM)
	socket("netlink", unix.AF_NETLINK, unix.SOCK_RAW)
	call := func(what string, number uintptr, a, b, c, d uintptr) {
		_, _, errno := unix.Syscall6(number, a, b, c, d, 0, 0)
		// What fails for its arguments was let through.
		if errno == unix.ENOSYS || errno == unix.EPERM || errno == unix.EAFNOSUPPORT {
			try(what, errno)
		} else {
			try(what, nil)
		}
	}
	// The kernel has no pair of these, which is another error.
	var pair [2]int32
	call("a pair of IPv4", unix.SYS_SOCKETPAIR, unix.AF_INET, unix.SOCK_STREAM, 0, uintptr(unsafe.Pointer(&pair[0])))
	// None of these can go well: the flags contradict each other, or nothing is named.
	call("clone into a namespace", unix.SYS_CLONE, unix.CLONE_NEWUSER|unix.CLONE_FS, 0, 0, 0)
	call("clone3", unix.SYS_CLONE3, 0, 0, 0, 0)
	call("unshare", unix.SYS_UNSHARE, unix.CLONE_NEWUSER, 0, 0, 0)
	call("setns", unix.SYS_SETNS, math.MaxUint32, 0, 0, 0)
	call("io_uring", unix.SYS_IO_URING_SETUP, 0, 0, 0, 0)
	call("shared memory", unix.SYS_SHMGET, 0, 4096, 0o600, 0)
	queue := []byte("adam-wrapper-test\x00")
	call("message queue", unix.SYS_MQ_OPEN, uintptr(unsafe.Pointer(&queue[0])), 0, 0, 0)
	call("a semaphore", unix.SYS_SEMGET, 0, 1, 0o600, 0)
	connect := func(what, address string) {
		conn, err := net.Dial("unix", address)
		if err == nil {
			_ = conn.Close()
		}
		try(what, err)
	}
	own, err := net.Listen("unix", "@adam-wrapper-own-"+fmt.Sprint(time.Now().UnixNano()))
	if err == nil {
		connect("its own abstract socket", own.Addr().String())
	} else {
		try("its own abstract socket", err)
	}
	connect("the abstract socket of another", abstract)
	connect("the socket of the spec", "/run/adam/sockets/node")
	connect("the gateway", gatewayPath)
	try("a signal to the wrapper", syscall.Kill(1, 0))
	open("the shared folder /dev/shm", "/dev/shm/adam-wrapper-test", os.O_CREATE|os.O_WRONLY)
	_ = os.Remove("/dev/shm/adam-wrapper-test")
	open("the key's file", keyPath, os.O_RDONLY)
	open("a folder that its spec does not name", "/", os.O_RDONLY)
	open("writing in a folder to read", readPath+"/new", os.O_CREATE|os.O_WRONLY)
	open("reading in a folder to read", readPath+"/file", os.O_RDONLY)
	open("writing in a folder to write", workPath+"/new", os.O_CREATE|os.O_WRONLY)
	open("the CA", caPath, os.O_RDONLY)
	open("writing in /tmp", "/tmp/new", os.O_CREATE|os.O_WRONLY)
	open("writing to /dev/null", os.DevNull, os.O_WRONLY|os.O_TRUNC)
	try("a program of the system", exec.Command("/bin/sh", "-c", "exit 0").Run())
	return out
}
