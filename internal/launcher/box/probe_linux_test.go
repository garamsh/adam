package box_test

import (
	"errors"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/box"
)

// TestMain lets the test binary be the supervisor of a box, as adam-launcher is, and a program in one.
func TestMain(m *testing.M) {
	if len(os.Args) > 1 {
		switch os.Args[1] {
		case box.Verb:
			for range 4 {
				go openAndClose()
			}
			os.Exit(box.Supervise())
		case "probe":
			os.Exit(probe(os.Args[2], os.Args[3:]))
		}
	}
	os.Exit(m.Run())
}

// openAndClose stands for whatever else of the supervisor's program has a file open for a moment while
// the supervisor puts its descriptors in order.
func openAndClose() {
	for range 200 {
		f, err := os.Open("/proc/self/stat")
		time.Sleep(20 * time.Microsecond)
		if err == nil {
			_ = f.Close()
		}
	}
}

// probe is a program in a box. It prints what it finds.
func probe(name string, args []string) int {
	switch name {
	case "environment":
		environment := os.Environ()
		slices.Sort(environment)
		fmt.Println(strings.Join(environment, "\n"))
	case "descriptors":
		// Read whole, so that the folder it reads is not open any more when it looks at each.
		entries, _ := os.ReadDir("/proc/self/fd")
		for _, entry := range entries {
			if to, err := os.Readlink("/proc/self/fd/" + entry.Name()); err == nil && !strings.Contains(to, "anon_inode") && !strings.HasPrefix(to, "/proc/") {
				fmt.Println(entry.Name(), to)
			}
		}
	case "steal":
		pid, _ := strconv.Atoi(args[0])
		for _, way := range steal(pid) {
			fmt.Println(way)
		}
	case "steal-from-a-child":
		child := exec.Command("sleep", "30")
		if err := child.Start(); err != nil {
			fmt.Println(err)
			return 1
		}
		for _, way := range steal(child.Process.Pid) {
			fmt.Println(way)
		}
		_ = child.Process.Kill()
	case "signal-the-first":
		for n := 1; n <= 64; n++ {
			_ = syscall.Kill(1, syscall.Signal(n))
		}
		time.Sleep(100 * time.Millisecond)
		fmt.Println("still here")
	case "flood-the-first":
		for range 2000 {
			// The first of each pair keeps its main thread in a handler.
			for n := syscall.Signal(32); n <= 34; n++ {
				_, _ = syscall.Kill(1, syscall.SIGUSR1), syscall.Kill(1, n)
			}
		}
		time.Sleep(100 * time.Millisecond)
		fmt.Println("still here")
	case "dial":
		conn, err := net.DialTimeout(args[0], args[1], 2*time.Second)
		if err != nil {
			fmt.Println("refused:", err)
			return 1
		}
		_ = conn.Close()
		fmt.Println("connected")
	case "limits":
		b, _ := os.ReadFile("/proc/self/limits")
		for line := range strings.Lines(string(b)) {
			if strings.HasPrefix(line, "Max core file size") {
				fmt.Print(strings.Join(strings.Fields(line), " "))
			}
		}
	case "key":
		if _, err := unix.KeyctlSearch(unix.KEY_SPEC_SESSION_KEYRING, "user", args[0], 0); err != nil {
			fmt.Println("no key")
		}
	default:
		return 2
	}
	return 0
}

// steal tries each way to the memory and the descriptors of another process of the same user and
// returns those that worked.
func steal(pid int) []string {
	var worked []string
	root := filepath.Join("/proc", strconv.Itoa(pid))
	if entries, err := os.ReadDir(root + "/fd"); err == nil {
		worked = append(worked, "list /proc/pid/fd")
		if len(entries) > 0 {
			if f, err := os.OpenFile(root+"/fd/"+entries[0].Name(), unix.O_PATH, 0); err == nil {
				worked = append(worked, "open /proc/pid/fd")
				_ = f.Close()
			}
		}
	}
	if f, err := os.Open(root + "/mem"); err == nil {
		worked = append(worked, "open /proc/pid/mem")
		_ = f.Close()
	}
	if _, err := os.ReadFile(root + "/environ"); err == nil {
		worked = append(worked, "read /proc/pid/environ")
	}
	if _, err := os.Readlink(root + "/cwd"); err == nil {
		worked = append(worked, "follow /proc/pid/cwd")
	}
	if pidfd, err := unix.PidfdOpen(pid, 0); err == nil {
		for fd := range 32 {
			if got, err := unix.PidfdGetfd(pidfd, fd, 0); err == nil {
				worked = append(worked, "pidfd_getfd")
				_ = unix.Close(got)
				break
			}
		}
		_ = unix.Close(pidfd)
	}
	local := make([]byte, 1)
	remote := []unix.RemoteIovec{{Base: 0x400000, Len: 1}}
	vec := []unix.Iovec{{Base: &local[0], Len: 1}}
	// A wrong address is told only to one who may look.
	if _, err := unix.ProcessVMReadv(pid, vec, remote, 0); err == nil || errors.Is(err, unix.EFAULT) {
		worked = append(worked, "process_vm_readv")
	}
	if err := unix.PtraceSeize(pid); err == nil {
		worked = append(worked, "ptrace")
	}
	return worked
}
