"""The way from Adam's boxes to what the runner serves them on this machine.

A box reaches no address of the machine it runs on, and the machine takes no connection
from a container. So a container of its own takes the boxes' connections, and the
runner, which dials in to it, carries each to its target: a server of the runner, or the
words of a command whose input and output reach it.
"""

import contextlib
import secrets
import socket
import subprocess
import threading
import time
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path

from runner import RunnerError
from runner.docker_gate import IMAGE, docker
from runner.relay_inside import splice

INSIDE = Path(__file__).resolve().parent / "relay_inside.py"
BACK_PORT = 9000
FIRST_PORT = 9100
STARTS_WITHIN = 60.0
# Run by `python -c` in the container of a tool server: its port as input and output.
TO_PORT = """
import socket, sys, threading
line = socket.create_connection(("127.0.0.1", int(sys.argv[1])))
def take():
    while piece := line.recv(65536):
        sys.stdout.buffer.write(piece)
        sys.stdout.buffer.flush()
    sys.stdout.close()
back = threading.Thread(target=take)
back.start()
while piece := sys.stdin.buffer.read1(65536):
    line.sendall(piece)
line.shutdown(socket.SHUT_WR)
back.join()
"""

# Where a connection goes: the port of a server on this machine, or a command.
Target = int | Sequence[str]


def through_command(connection: socket.socket, words: Sequence[str]) -> None:
    with subprocess.Popen(
        list(words), stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as process:
        assert process.stdin and process.stdout

        def out() -> None:
            assert process.stdout
            with contextlib.suppress(OSError):
                while piece := process.stdout.read1(65536):  # type: ignore[attr-defined]
                    connection.sendall(piece)
                connection.shutdown(socket.SHUT_WR)

        back = threading.Thread(target=out)
        back.start()
        with contextlib.suppress(OSError):
            while piece := connection.recv(65536):
                process.stdin.write(piece)
                process.stdin.flush()
        with contextlib.suppress(OSError):
            process.stdin.close()
        back.join()
    connection.close()


@dataclass
class Dialled:
    """The runner's end of a relay that listens at `address`."""

    address: str
    back_port: int
    secret: str
    targets: Mapping[str, Target]

    def __post_init__(self) -> None:
        self.control = self.dial()
        self.control.sendall(f"{self.secret} control\n".encode())
        self.lines = self.control.makefile("rb")
        if self.lines.readline() != b"ready\n":
            self.close()
            raise RunnerError("the relay did not take the runner")
        threading.Thread(target=self.serve, daemon=True).start()

    def dial(self) -> socket.socket:
        until = time.monotonic() + STARTS_WITHIN
        while True:
            try:
                return socket.create_connection((self.address, self.back_port))
            except OSError:
                if time.monotonic() > until:
                    raise
                time.sleep(0.1)

    def serve(self) -> None:
        with contextlib.suppress(OSError, ValueError):
            for said in self.lines:
                service, number = said.decode().split()
                threading.Thread(
                    target=self.carry, args=(service, number), daemon=True
                ).start()

    def carry(self, service: str, number: str) -> None:
        with contextlib.suppress(OSError):
            connection = self.dial()
            connection.sendall(f"{self.secret} data {number}\n".encode())
            target = self.targets[service]
            if isinstance(target, int):
                splice(connection, socket.create_connection(("127.0.0.1", target)))
            else:
                through_command(connection, target)

    def close(self) -> None:
        with contextlib.suppress(OSError):
            self.control.shutdown(socket.SHUT_RDWR)
        with contextlib.suppress(OSError):
            self.lines.close()
        self.control.close()


@dataclass
class Relay:
    """The relay's container, and the runner dialled in to it. Use it in a `with`."""

    name: str
    # The label by which the gate's sweep removes what a killed runner left.
    label: str
    targets: Mapping[str, Target]
    ports: dict[str, int] = field(default_factory=dict)

    def __enter__(self) -> "Relay":
        secret = secrets.token_hex(16)
        self.ports = {
            service: FIRST_PORT + number for number, service in enumerate(self.targets)
        }
        words = ["run", "--detach", "--name", self.name, "--label", self.label]
        words += ["--cap-drop", "ALL", "--security-opt", "no-new-privileges"]
        words += ["--read-only", "--user", "65534:65534"]
        words += [IMAGE, "python", "-B", "-c", INSIDE.read_text(encoding="utf-8")]
        words += [secret, str(BACK_PORT)]
        words += [f"{service}:{port}" for service, port in self.ports.items()]
        docker(*words)
        try:
            self.address = docker(
                "inspect",
                self.name,
                "--format",
                "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
            )
            self.dialled = Dialled(self.address, BACK_PORT, secret, self.targets)
        except BaseException:
            self.remove()
            raise
        return self

    def at(self, service: str) -> str:
        """The `host:port` by which a box reaches the service."""
        return f"{self.address}:{self.ports[service]}"

    def remove(self) -> None:
        docker("rm", "--force", "--volumes", self.name)

    def __exit__(self, *_: object) -> None:
        try:
            self.dialled.close()
        finally:
            self.remove()
