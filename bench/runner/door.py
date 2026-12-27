"""The door by which Adam's MICA connection reaches the computer of a task.

It answers the calls of MICA's node API v1 that the connection makes, and does each by a
command in the computer, as the user the agents run as. The command is begun with the
words given, such as `docker exec`, so no container holds the Docker socket.
"""

import base64
import json
import secrets
import selectors
import shutil
import ssl
import subprocess
import tempfile
import threading
from collections.abc import Sequence
from dataclasses import dataclass, field
from fnmatch import fnmatchcase
from hashlib import sha256
from hmac import compare_digest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path, PurePosixPath
from urllib.parse import parse_qs, urlsplit

PROBLEM = "tag:sandbox.garam.sh,2026:node-api/"
# MICA's guest runs so many execs at once; adam-mica sends a refused one again.
MOST_EXECS = 16
LARGEST_BODY = 16 * 1024 * 1024
# Scripts of the computer end with these for what the node API names a problem.
NOT_A_FILE, NOTHING_THERE, NOT_A_FOLDER = 66, 67, 68
# A path that passes a link is refused, as MICA refuses it.
NO_LINK = f"""
p=$1
while [ "$p" != / ] && [ "$p" != . ]; do
    [ -L "$p" ] && exit {NOT_A_FILE}
    p=$(dirname "$p")
done
"""
READ = f"""{NO_LINK}
[ -e "$1" ] || exit {NOTHING_THERE}
[ -f "$1" ] || exit {NOT_A_FILE}
exec cat -- "$1"
"""
WRITE = f"""{NO_LINK}
mkdir -p -- "$(dirname "$1")" && cat > "$1" || exit {NOT_A_FILE}
"""
LIST = f"""
[ -e "$1" ] || exit {NOTHING_THERE}
[ -d "$1" ] || exit {NOT_A_FOLDER}
exec find "$1" -mindepth 1 -maxdepth 1 -printf '%y\\t%s\\t%p\\0'
"""
# A folder that is not there, and one that may not be read, give what was found.
SEARCH = """
find "$1" ! -type d -printf '%P\\0' 2>/dev/null
true
"""
# Run at the head of an exec, in a session of its own, so that the whole of it can be
# killed. The pid is written where the killing looks for it.
BEGIN = 'echo $$ > "$0"; exec "$@"'
# Named by `-s`: dash, the `sh` of the task's image, takes no `--` after `-9`.
KILL = 'kill -s KILL -- "-$(cat "$1")" 2>/dev/null; rm -f "$1"'
KINDS = {"f": "file", "d": "directory", "l": "symlink"}


class Problem(Exception):
    def __init__(self, status: int, name: str, detail: str) -> None:
        super().__init__(detail)
        self.status = status
        self.name = name
        self.detail = detail


PROBLEMS = {
    NOT_A_FILE: Problem(400, "invalid-request", "not a regular file"),
    NOTHING_THERE: Problem(404, "file-not-found", "nothing there"),
    NOT_A_FOLDER: Problem(400, "invalid-request", "not a directory"),
}


@dataclass(frozen=True)
class Computer:
    """The words that run a command in the computer, its input passed on."""

    words: Sequence[str]
    # Those that add one variable to the command's environment, before its value.
    variable: Sequence[str] = ("-e",)
    # The words that stand between those and the command.
    where: Sequence[str] = ()

    def command(
        self, command: Sequence[str], env: dict[str, str] | None = None
    ) -> list[str]:
        words = list(self.words)
        for name, value in (env or {}).items():
            words += [*self.variable, f"{name}={value}"]
        return [*words, *self.where, *command]

    def script(self, script: str, path: str, given: bytes = b"") -> bytes:
        done = subprocess.run(
            self.command(["sh", "-c", script, "sh", path]),
            input=given,
            capture_output=True,
            check=False,
        )
        if done.returncode == 0:
            return done.stdout
        if problem := PROBLEMS.get(done.returncode):
            raise problem
        said = done.stderr.decode(errors="replace").strip()
        raise Problem(502, "runtime-failed", said or f"code {done.returncode}")


def docker_computer(container: str, user: str) -> Computer:
    return Computer(["docker", "exec", "-i", "-u", user], where=[container])


def digest(content: bytes) -> str:
    return f"sha256:{sha256(content).hexdigest()}"


def patched(content: bytes, diff: bytes) -> bytes | None:
    """The content with the unified diff applied, by this machine's `patch`."""
    with tempfile.TemporaryDirectory(prefix="adam-door-") as folder:
        file = Path(folder) / "file"
        file.write_bytes(content)
        program = shutil.which("patch") or "patch"
        done = subprocess.run(
            [program, "--silent", "--batch", "--fuzz=0", str(file)],
            input=diff,
            capture_output=True,
            cwd=folder,
            check=False,
        )
        return file.read_bytes() if done.returncode == 0 else None


def matches(pattern: Sequence[str], path: Sequence[str]) -> bool:
    """A glob matched part by part; `**` stands for any number of parts."""
    if not pattern:
        return not path
    if pattern[0] == "**":
        return any(matches(pattern[1:], path[at:]) for at in range(len(path) + 1))
    return (
        bool(path)
        and fnmatchcase(path[0], pattern[0])
        and matches(pattern[1:], path[1:])
    )


@dataclass
class Door:
    computer: Computer
    namespace: str
    sandbox: str
    token: str = field(repr=False)
    execs: threading.Semaphore = field(
        default_factory=lambda: threading.Semaphore(MOST_EXECS)
    )

    @property
    def base(self) -> str:
        return f"/v1/namespaces/{self.namespace}/sandboxes/{self.sandbox}/"

    def read(self, path: str) -> bytes:
        return self.computer.script(READ, path)

    def write(self, path: str, content: bytes) -> None:
        self.computer.script(WRITE, path, content)

    def patch(self, path: str, request: dict[str, object]) -> None:
        current = self.read(path)
        expected = str(request.get("expectedDigest"))
        if digest(current) == expected:
            return
        diff = base64.b64decode(str(request.get("patch")))
        new = patched(current, diff)
        if (
            new is None
            or digest(current) != str(request.get("baseDigest"))
            or digest(new) != expected
        ):
            raise Problem(409, "file-conflict", "neither digest")
        self.write(path, new)

    def entries(self, path: str) -> list[dict[str, object]]:
        found = []
        for item in self.computer.script(LIST, path).split(b"\0")[:-1]:
            kind, size, name = item.decode(errors="replace").split("\t", 2)
            entry = {"path": name, "kind": KINDS.get(kind, "other"), "size": int(size)}
            found.append(entry)
        return found

    def search(self, path: str, pattern: str) -> list[str]:
        below = self.computer.script(SEARCH, path).split(b"\0")[:-1]
        parts = pattern.split("/")
        names = (name.decode(errors="replace") for name in below)
        return [name for name in names if matches(parts, PurePosixPath(name).parts)]


class DoorServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, door: Door, context: ssl.SSLContext | None = None) -> None:
        super().__init__(("127.0.0.1", 0), Handler)
        self.door = door
        self.context = context
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def get_request(self) -> tuple[object, object]:  # type: ignore[override]
        connection, address = super().get_request()
        if self.context:
            # The handshake is made by the thread that serves the connection.
            connection = self.context.wrap_socket(
                connection, server_side=True, do_handshake_on_connect=False
            )
        return connection, address

    def handle_error(self, request: object, client_address: object) -> None:
        """Silent: a killed agent breaks its connections off."""


class Handler(BaseHTTPRequestHandler):
    server: DoorServer
    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: object) -> None:
        """Silent: what is asked holds what is in the computer."""

    def do_GET(self) -> None:
        self.answer_call("GET")

    def do_POST(self) -> None:
        self.answer_call("POST")

    def do_PUT(self) -> None:
        self.answer_call("PUT")

    def do_PATCH(self) -> None:
        self.answer_call("PATCH")

    def answer_call(self, method: str) -> None:
        door = self.server.door
        # One call for each connection: nothing is left to read after it.
        self.close_connection = True
        try:
            body = self.body()
            said = self.headers.get("Authorization", "")
            if not compare_digest(said, f"Bearer {door.token}"):
                raise Problem(401, "invalid-request", "no such token")
            url = urlsplit(self.path)
            query = {name: values[0] for name, values in parse_qs(url.query).items()}
            if not url.path.startswith(door.base):
                raise Problem(404, "invalid-request", "no such computer")
            path = query.get("path", "")
            match method, url.path.removeprefix(door.base):
                case "POST", "exec":
                    self.exec(json.loads(body))
                case "GET", "file":
                    self.reply(200, door.read(path), "application/octet-stream")
                case "PUT", "file":
                    door.write(path, body)
                    self.reply(204)
                case "PATCH", "file":
                    door.patch(path, json.loads(body))
                    self.reply(204)
                case "GET", "files":
                    self.reply_json({"entries": door.entries(path)})
                case "GET", "files/search":
                    found = door.search(path, query.get("pattern", ""))
                    self.reply_json({"matches": found})
                case _:
                    raise Problem(400, "invalid-request", "no such call")
        except Problem as problem:
            self.refuse(problem)
        except (ValueError, KeyError, TypeError):
            self.refuse(Problem(400, "invalid-request", "unreadable"))

    def refuse(self, problem: Problem) -> None:
        said = {"type": PROBLEM + problem.name, "detail": problem.detail}
        self.reply(problem.status, json.dumps(said).encode())

    def body(self) -> bytes:
        length = int(self.headers.get("Content-Length") or 0)
        if not 0 <= length <= LARGEST_BODY:
            raise Problem(400, "invalid-request", "too large")
        return self.rfile.read(length)

    def reply(
        self, status: int, body: bytes = b"", kind: str = "application/json"
    ) -> None:
        self.send_response(status)
        self.send_header("Connection", "close")
        if status != 204:
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def reply_json(self, said: object) -> None:
        self.reply(200, json.dumps(said).encode())

    def line(self, said: object) -> None:
        data = json.dumps(said).encode() + b"\n"
        self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")

    def gone(self) -> bool:
        """Whether the caller, who sends nothing more, has closed the connection."""
        self.connection.settimeout(0.05)
        try:
            return not self.connection.recv(1)
        except (TimeoutError, ssl.SSLWantReadError):
            return False
        except OSError:
            return True
        finally:
            self.connection.settimeout(None)

    def exec(self, request: dict[str, object]) -> None:
        door = self.server.door
        command = request["command"]
        env = request.get("env") or {}
        if not isinstance(command, list) or not command or not isinstance(env, dict):
            raise Problem(400, "invalid-request", "no command")
        if not door.execs.acquire(blocking=False):
            detail = "exec: the guest runs the most commands"
            raise Problem(502, "runtime-failed", detail)
        try:
            self.run(
                [str(word) for word in command],
                {str(name): str(value) for name, value in env.items()},
            )
        finally:
            door.execs.release()

    def run(self, command: list[str], env: dict[str, str]) -> None:
        computer = self.server.door.computer
        pid = f"/tmp/.door-{secrets.token_hex(8)}"
        words = ["setsid", "-w", "sh", "-c", BEGIN, pid, *command]
        self.send_response(200)
        self.send_header("Connection", "close")
        self.send_header("Content-Type", "application/x-ndjson")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        done = False
        with (
            subprocess.Popen(
                computer.command(words, env),
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            ) as process,
            selectors.DefaultSelector() as ready,
        ):
            try:
                assert process.stdout and process.stderr
                ready.register(process.stdout, selectors.EVENT_READ, "stdout")
                ready.register(process.stderr, selectors.EVENT_READ, "stderr")
                ready.register(self.connection, selectors.EVENT_READ, None)
                pipes = 2
                while pipes:
                    for key, _ in ready.select():
                        if key.data is None:
                            if self.gone():
                                return
                            continue
                        piece = key.fileobj.read1(65536)  # type: ignore[union-attr]
                        if not piece:
                            ready.unregister(key.fileobj)
                            pipes -= 1
                            continue
                        data = base64.b64encode(piece).decode()
                        self.line({"stream": key.data, "data": data})
                code = process.wait()
                done = True
                self.line({"exit": {"code": code if code >= 0 else 128 - code}})
                self.wfile.write(b"0\r\n\r\n")
            finally:
                # As MICA does, a command whose answer nobody reads is killed.
                if not done:
                    computer_kill = ["sh", "-c", KILL, "sh", pid]
                    subprocess.run(
                        computer.command(computer_kill),
                        capture_output=True,
                        check=False,
                    )
                    process.kill()
                else:
                    subprocess.run(
                        computer.command(["rm", "-f", pid]),
                        capture_output=True,
                        check=False,
                    )
