import socket
import sys
import threading
import unittest
from functools import partial

from runner import RunnerError
from runner.relay import Dialled
from runner.relay_inside import Relay, listen


def free_port() -> int:
    with socket.create_server(("127.0.0.1", 0)) as server:
        return int(server.getsockname()[1])


def echo() -> int:
    """A server of this machine that says back what it is told."""
    server = socket.create_server(("127.0.0.1", 0))

    def serve() -> None:
        connection, _ = server.accept()
        with connection, server:
            while piece := connection.recv(100):
                connection.sendall(piece)

    threading.Thread(target=serve, daemon=True).start()
    return int(server.getsockname()[1])


def through(port: int, words: bytes) -> bytes:
    with socket.create_connection(("127.0.0.1", port), timeout=30) as line:
        line.sendall(words)
        line.shutdown(socket.SHUT_WR)
        said = b""
        while piece := line.recv(100):
            said += piece
    return said


class ARelayedConnection(unittest.TestCase):
    def dialled(self, secret: str, **targets: int | list[str]) -> dict[str, int]:
        relay = Relay("secret")
        ports = {name: free_port() for name in targets}
        back = free_port()
        for name, port in ports.items():
            listen(port, partial(relay.front, name))
        listen(back, relay.back)
        self.addCleanup(Dialled("127.0.0.1", back, secret, targets).close)
        return ports

    def test_it_reaches_a_server_of_the_runner(self) -> None:
        ports = self.dialled("secret", door=echo())

        self.assertEqual(through(ports["door"], b"words"), b"words")

    def test_it_reaches_the_input_and_output_of_a_command(self) -> None:
        upper = "import sys; print(sys.stdin.read().upper(), end='')"
        ports = self.dialled("secret", tools=[sys.executable, "-c", upper])

        self.assertEqual(through(ports["tools"], b"words"), b"WORDS")

    def test_who_does_not_hold_the_secret_takes_over_nothing(self) -> None:
        with self.assertRaises((RunnerError, OSError)):
            self.dialled("another", door=echo())


if __name__ == "__main__":
    unittest.main()
