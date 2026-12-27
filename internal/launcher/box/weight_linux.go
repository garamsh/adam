package box

import (
	"bytes"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"strconv"
	"strings"
)

// Weigh gives a process that runs already its weight against the boxes. One that is a service of the
// machine keeps the weight its unit has.
func (m *Maker) Weigh(pid int, name string, weight uint32) error {
	if m.scope == "" {
		return errors.New("no control groups")
	}
	group, err := os.ReadFile(fmt.Sprintf("/proc/%d/cgroup", pid))
	if err != nil {
		return err
	}
	if g := strings.TrimSpace(string(group)); strings.HasSuffix(g, ".service") || strings.Contains(g, "/"+slice+"/") {
		return nil
	}
	busctl, err := exec.LookPath("busctl")
	if err != nil {
		return err
	}
	out, err := exec.Command(busctl, "--user", "--quiet", "call",
		"org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager",
		"StartTransientUnit", "ssa(sv)a(sa(sv))", fmt.Sprintf("%s-%d.scope", name, pid), "fail", "4",
		"PIDs", "au", "1", strconv.Itoa(pid), "Slice", "s", slice, "CPUWeight", "t", strconv.FormatUint(uint64(weight), 10),
		"CollectMode", "s", "inactive-or-failed", "0").CombinedOutput()
	if err != nil {
		return fmt.Errorf("make a scope: %w: %s", err, bytes.TrimSpace(out))
	}
	return nil
}
