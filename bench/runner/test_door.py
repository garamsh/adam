import base64
import json
import socket
import tempfile
import threading
import time
import unittest
from hashlib import sha256
from http.client import HTTPConnection, HTTPResponse
from pathlib import Path
from urllib.parse import urlencode

from runner.door import (
    MOST_EXECS,
    Computer,
    Door,
    DoorServer,
    docker_computer,
)

TOKEN = "token-of-the-test"
BASE = "/v1/namespaces/bench/sandboxes/task"
# This machine in place of a computer: the door's words run its commands here.
HERE = Computer(["env"], variable=())


def digest(content: bytes) -> str:
    return f"sha256:{sha256(content).hexdigest()}"


class OfTheNodeApi(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.door = Door(HERE, "bench", "task", TOKEN)
        self.server = DoorServer(self.door)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    def send(
        self,
        method: str,
        call: str,
        body: bytes = b"",
        token: str = TOKEN,
        **query: str,
    ) -> tuple[HTTPConnection, HTTPResponse]:
        line = HTTPConnection("127.0.0.1", self.server.server_port, timeout=30)
        self.addCleanup(line.close)
        url = f"{BASE}/{call}?{urlencode(query)}"
        line.request(method, url, body, {"Authorization": f"Bearer {token}"})
        return line, line.getresponse()

    def call(
        self, method: str, call: str, body: bytes = b"", **query: str
    ) -> tuple[int, bytes]:
        _, answer = self.send(method, call, body, **query)
        return answer.status, answer.read()

    def problem(self, found: tuple[int, bytes]) -> tuple[int, str]:
        return found[0], json.loads(found[1])["type"].rpartition("/")[2]

    def lines(self, command: list[str], **env: str) -> list[dict[str, object]]:
        asked = json.dumps({"command": command, "env": env}).encode()
        status, said = self.call("POST", "exec", asked)
        self.assertEqual(status, 200)
        return [json.loads(line) for line in said.splitlines()]

    def test_an_exec_gives_its_output_by_stream_and_its_code(self) -> None:
        script = 'echo "$WORD"; echo no >&2; exit 3'
        lines = self.lines(["sh", "-c", script], WORD="yes")

        said = {
            str(line["stream"]): base64.b64decode(str(line["data"]))
            for line in lines[:-1]
        }
        self.assertEqual(said, {"stdout": b"yes\n", "stderr": b"no\n"})
        self.assertEqual(lines[-1], {"exit": {"code": 3}})

    def test_a_command_whose_caller_goes_away_is_killed_with_its_children(self) -> None:
        mark = self.folder / "after"
        script = f'echo begun; (sleep 1; touch "{mark}") & wait'
        asked = json.dumps({"command": ["sh", "-c", script]}).encode()
        line, answer = self.send("POST", "exec", asked)
        self.assertIn(b"stdout", answer.readline())

        line.sock.shutdown(socket.SHUT_RDWR) if line.sock else None
        answer.close()
        time.sleep(2)

        self.assertFalse(mark.exists())

    def test_one_exec_more_than_a_computer_runs_is_refused_as_mica_does(self) -> None:
        self.door.execs = threading.Semaphore(0)
        asked = json.dumps({"command": ["true"]}).encode()

        status, said = self.call("POST", "exec", asked)

        self.assertEqual(MOST_EXECS, 16)
        self.assertEqual(status, 502)
        self.assertIn("runs the most commands", json.loads(said)["detail"])

    def test_a_file_is_written_with_its_folders_and_read(self) -> None:
        path = str(self.folder / "new" / "file")

        written = self.call("PUT", "file", b"words", path=path, owner="1:1")
        read = self.call("GET", "file", path=path)

        self.assertEqual((written[0], read), (204, (200, b"words")))

    def test_what_is_no_file_of_its_own_is_not_read(self) -> None:
        (self.folder / "real").mkdir()
        (self.folder / "real" / "file").write_bytes(b"x")
        (self.folder / "link").symlink_to(self.folder / "real")

        through = self.call("GET", "file", path=str(self.folder / "link" / "file"))
        folder = self.call("GET", "file", path=str(self.folder / "real"))
        nothing = self.call("GET", "file", path=str(self.folder / "none"))

        self.assertEqual(self.problem(through), (400, "invalid-request"))
        self.assertEqual(self.problem(folder), (400, "invalid-request"))
        self.assertEqual(self.problem(nothing), (404, "file-not-found"))

    def test_a_patch_is_applied_only_to_the_content_it_was_made_from(self) -> None:
        file = self.folder / "file"
        file.write_bytes(b"one\ntwo\n")
        diff = b"--- a\n+++ b\n@@ -1,2 +1,2 @@\n one\n-two\n+three\n"
        asked = {
            "baseDigest": digest(b"one\ntwo\n"),
            "expectedDigest": digest(b"one\nthree\n"),
            "patch": base64.b64encode(diff).decode(),
        }

        first = self.call("PATCH", "file", json.dumps(asked).encode(), path=str(file))
        again = self.call("PATCH", "file", json.dumps(asked).encode(), path=str(file))
        file.write_bytes(b"another\n")
        other = self.call("PATCH", "file", json.dumps(asked).encode(), path=str(file))

        self.assertEqual((first[0], again[0]), (204, 204))
        self.assertEqual(self.problem(other), (409, "file-conflict"))
        self.assertEqual(file.read_bytes(), b"another\n")

    def test_a_folder_is_listed_and_searched_by_a_glob(self) -> None:
        (self.folder / "src" / "deep").mkdir(parents=True)
        (self.folder / "src" / "deep" / "a.py").write_bytes(b"12")
        (self.folder / "b.py").write_bytes(b"")

        _, listed = self.call("GET", "files", path=str(self.folder))
        _, found = self.call(
            "GET", "files/search", path=str(self.folder), pattern="src/**/*.py"
        )

        entries = {e["path"]: e["kind"] for e in json.loads(listed)["entries"]}
        self.assertEqual(
            entries,
            {f"{self.folder}/src": "directory", f"{self.folder}/b.py": "file"},
        )
        self.assertEqual(json.loads(found)["matches"], ["src/deep/a.py"])

    def test_every_call_goes_by_the_computers_words(self) -> None:
        # A computer that notes the program it is asked to run, and runs none of it.
        asked, file = self.folder / "asked", self.folder / "file"
        note = f'echo "$1" >> "{asked}"; exit 66'
        self.door.computer = Computer(["sh", "-c", note, "sh"], variable=())
        file.write_bytes(b"of this machine")

        self.call("POST", "exec", json.dumps({"command": ["rm", str(file)]}).encode())
        self.call("GET", "file", path=str(file))
        self.call("PUT", "file", b"other", path=str(file))
        self.call("GET", "files", path=str(self.folder))
        self.call("GET", "files/search", path=str(self.folder), pattern="*")

        self.assertEqual(file.read_bytes(), b"of this machine")
        # The command in a session of its own and then the removal of the file that
        # holds its pid, and one script for each of the four calls about files. The
        # removal is asked for after the answer has ended.
        wanted = ["rm", "setsid", "sh", "sh", "sh", "sh"]
        until = time.monotonic() + 10
        while len(asked.read_text().split()) < len(wanted) and time.monotonic() < until:
            time.sleep(0.01)
        self.assertEqual(sorted(asked.read_text().split()), wanted)

    def test_the_computer_of_a_container_is_reached_by_docker_exec_in_it(self) -> None:
        computer = docker_computer("the-container", "agent")

        words = computer.command(["ls"], {"A": "1"})

        self.assertEqual(
            words,
            ["docker", "exec", "-i", "-u", "agent", "-e", "A=1", "the-container", "ls"],
        )

    def test_another_computer_than_the_tasks_is_not_answered(self) -> None:
        line = HTTPConnection("127.0.0.1", self.server.server_port, timeout=30)
        self.addCleanup(line.close)
        path = self.folder / "file"

        url = f"/v1/namespaces/bench/sandboxes/other/file?{urlencode({'path': path})}"
        line.request("PUT", url, b"x", {"Authorization": f"Bearer {TOKEN}"})

        self.assertEqual(line.getresponse().status, 404)
        self.assertFalse(path.exists())

    def test_a_call_without_the_token_does_nothing(self) -> None:
        path = self.folder / "file"

        _, answer = self.send("PUT", "file", b"x", token="other", path=str(path))

        self.assertEqual(answer.status, 401)
        self.assertFalse(path.exists())


if __name__ == "__main__":
    unittest.main()
