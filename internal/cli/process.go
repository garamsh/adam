package cli

import (
	"os"
	"os/exec"
	"runtime"
	"syscall"
	"time"
)

// process is one of the two programs of a body: started, watched and started again.
type process struct {
	name string
	// log is the file that the program writes to, and logged how long it was when the program started.
	log     string
	logged  int64
	command func() (cmd *exec.Cmd, done func(), err error)

	cmd *exec.Cmd
	// exited gets the end of the running program, once.
	exited chan error
	// restart fires when an ended program is to be started again.
	restart <-chan time.Time
	started time.Time
	delay   time.Duration
}

func (p *process) running() bool { return p.cmd != nil }

// start starts the program in a process group of its own, so that a signal of the terminal reaches
// only the command line, which ends them in order.
func (p *process) start(now time.Time) error {
	cmd, done, err := p.command()
	if err != nil {
		return err
	}
	defer done()
	info, err := os.Stat(p.log)
	if err != nil {
		return err
	}
	p.logged = info.Size()
	cmd.SysProcAttr = childAttributes()
	started := make(chan error, 1)
	exited := make(chan error, 1)
	go func() {
		// On Linux a child is signalled when the thread that started it ends, so this goroutine keeps
		// its thread until the child is gone.
		runtime.LockOSThread()
		defer runtime.UnlockOSThread()
		err := cmd.Start()
		started <- err
		if err == nil {
			exited <- cmd.Wait()
		}
	}()
	if err := <-started; err != nil {
		return err
	}
	p.cmd, p.exited, p.started, p.restart = cmd, exited, now, nil
	return nil
}

// ended notes that the program is gone and sets the time of the next start.
func (p *process) ended(now time.Time, timing Timing) {
	if p.delay == 0 || now.Sub(p.started) >= timing.Steady {
		p.delay = timing.MinDelay
	} else {
		p.delay = min(2*p.delay, timing.MaxDelay)
	}
	p.cmd, p.exited = nil, nil
	p.restart = time.After(p.delay)
}

func (p *process) kill() {
	if p.running() {
		// The process may have ended already; its end arrives on exited either way.
		_ = p.cmd.Process.Signal(os.Kill)
	}
}

// stop asks the program to end and ends it when it has not within wait.
func (p *process) stop(wait time.Duration) {
	if !p.running() {
		return
	}
	_ = p.cmd.Process.Signal(syscall.SIGTERM)
	select {
	case <-p.exited:
	case <-time.After(wait):
		p.kill()
		<-p.exited
	}
	p.cmd, p.exited = nil, nil
}
