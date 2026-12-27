package cli_test

import "testing"

// A program that watches no pipe is ended by the kernel on Linux.
func TestLinuxEndsTheProgramsOfAKilledCommandLine(t *testing.T) {
	m := newMachine(t, demo)
	for _, program := range []string{"core", "launcher"} {
		m.write("state/adam/demo/"+program+".fake", "blind")
	}

	m.runAndKill()

	m.awaitEnd("core")
	m.awaitEnd("launcher")
}
