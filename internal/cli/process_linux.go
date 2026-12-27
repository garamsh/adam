package cli

import "syscall"

// childAttributes has the core and the launcher end when the command line dies without ending them,
// so that the next `adam run` finds the body free.
func childAttributes() *syscall.SysProcAttr {
	return &syscall.SysProcAttr{Setpgid: true, Pdeathsig: syscall.SIGTERM}
}
