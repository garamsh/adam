"""Run inside the relay's container, on the standard library alone: see relay.py.

The runner's machine takes no connection from a container, so the runner dials in. Each
connection that reaches a port of the relay is announced on the runner's control
connection, and the runner dials in once more to take it over.
"""

import contextlib
import socket
import sys
import threading
from collections.abc import Callable
from functools import partial


def pipe(source: socket.socket, into: socket.socket) -> None:
    try:
        while piece := source.recv(65536):
            into.sendall(piece)
        into.shutdown(socket.SHUT_WR)
    except OSError:
        for end in (source, into):
            with contextlib.suppress(OSError):
                end.shutdown(socket.SHUT_RDWR)


def splice(one: socket.socket, other: socket.socket) -> None:
    back = threading.Thread(target=pipe, args=(other, one))
    back.start()
    pipe(one, other)
    back.join()
    one.close()
    other.close()


def line(connection: socket.socket) -> bytes:
    said = b""
    while not said.endswith(b"\n") and len(said) < 200:
        piece = connection.recv(1)
        if not piece:
            return b""
        said += piece
    return said.strip()


class Relay:
    def __init__(self, secret: str) -> None:
        self.secret = secret.encode()
        self.control: socket.socket | None = None
        self.waiting: dict[bytes, socket.socket] = {}
        self.lock = threading.Lock()
        self.made = 0

    def front(self, service: str, connection: socket.socket) -> None:
        with self.lock:
            self.made += 1
            number = str(self.made).encode()
            self.waiting[number] = connection
            try:
                if self.control is None:
                    raise OSError
                self.control.sendall(service.encode() + b" " + number + b"\n")
            except OSError:
                self.waiting.pop(number).close()

    def back(self, connection: socket.socket) -> None:
        words = line(connection).split()
        if words[:1] != [self.secret]:
            connection.close()
        elif words[1:] == [b"control"]:
            with self.lock:
                self.control = connection
            connection.sendall(b"ready\n")
        elif len(words) == 3 and words[1] == b"data" and words[2] in self.waiting:
            splice(self.waiting.pop(words[2]), connection)
        else:
            connection.close()


def listen(port: int, take: Callable[[socket.socket], None]) -> None:
    server = socket.create_server(("0.0.0.0", port))

    def accept() -> None:
        while True:
            connection, _ = server.accept()
            threading.Thread(target=take, args=(connection,), daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()


def main() -> None:
    """The arguments: the secret, the port to dial, and each `service:port`."""
    relay = Relay(sys.argv[1])
    for named in sys.argv[3:]:
        service, _, port = named.partition(":")
        listen(int(port), partial(relay.front, service))
    listen(int(sys.argv[2]), relay.back)
    threading.Event().wait()


if __name__ == "__main__":
    main()
