package wrapper

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"math"
	"os"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"unsafe"

	"golang.org/x/sys/unix"

	"github.com/garamsh/adam/internal/launcher/box"
)

// Verb is the first argument of the program that becomes the plugin.
const Verb = "enter"

// The descriptors of that program behind those of the plugin.
const (
	orderFD = 7 + iota
	reasonFD
)

// scoped is the version of Landlock, that of Linux 6.12, that keeps abstract Unix sockets and signals in.
const scoped = 6

// order says what to start and what it may have.
type order struct {
	Program     string   `json:"program"`
	Arguments   []string `json:"arguments"`
	Environment []string `json:"environment"`
	// Readable and Writable are the folders of the spec.
	Readable []string `json:"readable"`
	Writable []string `json:"writable"`
	// CA is empty where the container has none.
	CA string `json:"ca"`
}

// Enter becomes the plugin. It returns only when that failed, with the exit status.
func Enter() int {
	reason := os.NewFile(reasonFD, "reason")
	err := enter()
	if reason != nil {
		_, _ = reason.WriteString(err.Error())
	}
	return 1
}

func enter() error {
	// The walls are those of one thread, and it is this one that becomes the program.
	runtime.LockOSThread()
	if err := unix.CloseRange(orderFD, math.MaxUint32, unix.CLOSE_RANGE_CLOEXEC); err != nil {
		return fmt.Errorf("close what the plugin may not have: %w", err)
	}
	var o order
	if err := json.NewDecoder(os.NewFile(orderFD, "order")).Decode(&o); err != nil {
		return fmt.Errorf("read the order: %w", err)
	}
	if err := unix.Prctl(unix.PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0); err != nil {
		return fmt.Errorf("give up new rights: %w", err)
	}
	none := [2]unix.CapUserData{}
	if err := unix.Capset(&unix.CapUserHeader{Version: unix.LINUX_CAPABILITY_VERSION_3}, &none[0]); err != nil {
		return fmt.Errorf("give up all rights: %w", err)
	}
	if err := limitTasks(); err != nil {
		return fmt.Errorf("limit the plugin's processes: %w", err)
	}
	if err := os.Chdir(temporary); err != nil {
		return err
	}
	if err := keepIn(o); err != nil {
		return err
	}
	if err := filterCalls(); err != nil {
		return err
	}
	return fmt.Errorf("start %s: %w", o.Program, syscall.Exec(o.Program, append([]string{o.Program}, o.Arguments...), o.Environment))
}

// limitTasks gives the plugin box.MaxTasks processes and threads at most where they are counted for its Pod.
// Elsewhere a limit would count what other Pods run too, and one of them could leave the plugin no process.
func limitTasks() error {
	own, err := ownUsers()
	if err != nil || !own {
		return err
	}
	var is unix.Rlimit
	if err := unix.Getrlimit(unix.RLIMIT_NPROC, &is); err != nil {
		return err
	}
	// Nobody raises it again without a right that the plugin does not have, and neither does this.
	most := min(box.MaxTasks, is.Max)
	return unix.Setrlimit(unix.RLIMIT_NPROC, &unix.Rlimit{Cur: most, Max: most})
}

// ownUsers says whether the container has a user namespace other than the node's first. The kernel counts the
// processes of a user in each namespace by itself.
func ownUsers() (bool, error) {
	users, err := os.ReadFile("/proc/self/uid_map")
	return !allUsers(string(users)), err
}

// allUsers says whether a map of users is that of the first namespace, in which every user is itself.
func allUsers(users string) bool {
	return slices.Equal(strings.Fields(users), []string{"0", "0", strconv.FormatUint(math.MaxUint32, 10)})
}

// What a rule of Landlock allows.
const (
	readFile = unix.LANDLOCK_ACCESS_FS_READ_FILE
	read     = readFile | unix.LANDLOCK_ACCESS_FS_READ_DIR
	execute  = read | unix.LANDLOCK_ACCESS_FS_EXECUTE
	device   = readFile | unix.LANDLOCK_ACCESS_FS_WRITE_FILE | unix.LANDLOCK_ACCESS_FS_TRUNCATE
	// all are the rights on files of version scoped, but for making devices, which nobody here may.
	all = execute | device | unix.LANDLOCK_ACCESS_FS_IOCTL_DEV | unix.LANDLOCK_ACCESS_FS_REFER |
		unix.LANDLOCK_ACCESS_FS_REMOVE_DIR | unix.LANDLOCK_ACCESS_FS_REMOVE_FILE |
		unix.LANDLOCK_ACCESS_FS_MAKE_DIR | unix.LANDLOCK_ACCESS_FS_MAKE_REG | unix.LANDLOCK_ACCESS_FS_MAKE_SOCK |
		unix.LANDLOCK_ACCESS_FS_MAKE_FIFO | unix.LANDLOCK_ACCESS_FS_MAKE_SYM
	devices = unix.LANDLOCK_ACCESS_FS_MAKE_CHAR | unix.LANDLOCK_ACCESS_FS_MAKE_BLOCK
)

// enough is an error for a version of Landlock that cannot keep plugins apart. 0 is none.
func enough(version int) error {
	if version < scoped {
		return fmt.Errorf("the node cannot keep plugins apart: that needs Linux 6.12 or later with Landlock on (it has version %d of it, not %d)", version, scoped)
	}
	return nil
}

// keepIn leaves this thread the files that a plugin gets, and no process or abstract socket but its own
// and those of its children. What it does not name is closed, such as /dev/shm, which all containers of
// a Pod share.
func keepIn(o order) error {
	version, _, errno := unix.Syscall(unix.SYS_LANDLOCK_CREATE_RULESET, 0, 0, unix.LANDLOCK_CREATE_RULESET_VERSION)
	if errno != 0 {
		version = 0
	}
	if err := enough(int(version)); err != nil {
		return err
	}
	rules := unix.LandlockRulesetAttr{
		Access_fs: all | devices,
		Scoped:    unix.LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET | unix.LANDLOCK_SCOPE_SIGNAL,
	}
	set, _, errno := unix.Syscall(unix.SYS_LANDLOCK_CREATE_RULESET, uintptr(unsafe.Pointer(&rules)), unsafe.Sizeof(rules), 0)
	if errno != 0 {
		return fmt.Errorf("make the plugin's walls: %w", errno)
	}
	allow := func(path string, access uint64) error {
		fd, err := unix.Open(path, unix.O_PATH|unix.O_CLOEXEC, 0)
		if err != nil {
			return &fs.PathError{Op: "open", Path: path, Err: err}
		}
		defer unix.Close(fd)
		rule := unix.LandlockPathBeneathAttr{Allowed_access: access, Parent_fd: int32(fd)}
		if _, _, errno := unix.Syscall6(unix.SYS_LANDLOCK_ADD_RULE, set, unix.LANDLOCK_RULE_PATH_BENEATH, uintptr(unsafe.Pointer(&rule)), 0, 0, 0); errno != 0 {
			return fmt.Errorf("let the plugin have %s: %w", path, errno)
		}
		return nil
	}
	for _, path := range readable {
		// Not every image has each.
		if err := allow(path, execute); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
	}
	for _, path := range []string{"/dev/null", "/dev/zero", "/dev/full", "/dev/random", "/dev/urandom"} {
		if err := allow(path, device); err != nil {
			return err
		}
	}
	err := errors.Join(allow("/proc", read), allow(temporary, all), allow(o.Program, readFile|unix.LANDLOCK_ACCESS_FS_EXECUTE))
	if o.CA != "" {
		err = errors.Join(err, allow(o.CA, readFile))
	}
	for _, path := range o.Readable {
		err = errors.Join(err, allow(path, execute))
	}
	for _, path := range o.Writable {
		err = errors.Join(err, allow(path, all))
	}
	if err != nil {
		return err
	}
	if _, _, errno := unix.Syscall(unix.SYS_LANDLOCK_RESTRICT_SELF, set, 0, 0); errno != 0 {
		return fmt.Errorf("put the plugin behind its walls: %w", errno)
	}
	return nil
}

// closed are the calls for memory, queues and semaphores that all containers of a Pod share, and those for
// new namespaces, in which a plugin would have rights over more of the kernel. clone3 is one, since its
// flags are where no filter can look. Programs then use clone.
var closed = []uint32{
	unix.SYS_SHMGET, unix.SYS_SHMAT, unix.SYS_SHMCTL, unix.SYS_SHMDT,
	unix.SYS_MSGGET, unix.SYS_MSGSND, unix.SYS_MSGRCV, unix.SYS_MSGCTL,
	unix.SYS_SEMGET, unix.SYS_SEMOP, unix.SYS_SEMCTL, unix.SYS_SEMTIMEDOP,
	unix.SYS_MQ_OPEN, unix.SYS_MQ_UNLINK,
	unix.SYS_UNSHARE, unix.SYS_SETNS, unix.SYS_CLONE3,
}

// noNamespace refuses a clone into a new namespace. The other filter has looked at the architecture.
var noNamespace = []unix.SockFilter{
	{Code: unix.BPF_LD | unix.BPF_W | unix.BPF_ABS, K: 0},
	{Code: unix.BPF_JMP | unix.BPF_JEQ | unix.BPF_K, K: unix.SYS_CLONE, Jf: 3},
	// The lower half of the first argument, which holds the flags.
	{Code: unix.BPF_LD | unix.BPF_W | unix.BPF_ABS, K: 16},
	{Code: unix.BPF_JMP | unix.BPF_JSET | unix.BPF_K, Jf: 1, K: unix.CLONE_NEWUSER | unix.CLONE_NEWNS | unix.CLONE_NEWNET |
		unix.CLONE_NEWPID | unix.CLONE_NEWIPC | unix.CLONE_NEWUTS | unix.CLONE_NEWCGROUP},
	{Code: unix.BPF_RET | unix.BPF_K, K: unix.SECCOMP_RET_ERRNO | uint32(unix.EPERM)},
	{Code: unix.BPF_RET | unix.BPF_K, K: unix.SECCOMP_RET_ALLOW},
}

// filterCalls leaves this thread Unix sockets only, since all containers of a Pod share its network, and
// no new namespaces, whatever the runtime of the node refuses.
func filterCalls() error {
	calls, err := box.Filter([]uint32{unix.AF_UNIX}, closed)
	if err != nil {
		return err
	}
	for _, filter := range [][]unix.SockFilter{calls, noNamespace} {
		program := unix.SockFprog{Len: uint16(len(filter)), Filter: &filter[0]}
		if err := unix.Prctl(unix.PR_SET_SECCOMP, unix.SECCOMP_MODE_FILTER, uintptr(unsafe.Pointer(&program)), 0, 0); err != nil {
			return fmt.Errorf("filter the plugin's system calls: %w", err)
		}
	}
	return nil
}
