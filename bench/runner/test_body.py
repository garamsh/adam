"""Tests of how the runner starts and ends Adam's body."""

import os
import subprocess
import time
import unittest
from pathlib import Path
from unittest import mock

from runner.body import SYSTEM_HOSTS, Body, kill_all, processes_below
from runner.certs import SYSTEM_BUNDLE


def lives(process: int) -> bool:
    try:
        stat = Path(f"/proc/{process}/stat").read_text()
    except (FileNotFoundError, ProcessLookupError):  # gone, or goes as it is read
        return False
    return stat.rpartition(")")[2].split()[0] != "Z"


class BodyTest(unittest.TestCase):
    def test_a_kill_ends_what_the_body_started_and_what_that_started(self) -> None:
        script = "sh -c 'sleep 60; true' & sleep 60; true"
        root = subprocess.Popen(["sh", "-c", script])
        self.addCleanup(root.kill)
        while len(processes_below(root.pid)) < 3:
            time.sleep(0.01)
        below = processes_below(root.pid)

        kill_all(root.pid)
        root.wait()

        while any(lives(process) for process in below):
            time.sleep(0.01)

    def test_the_body_is_given_the_runners_authority_and_no_environment(self) -> None:
        body = Body(Path("/i"), Path("/h"), Path("/a/bundle.pem"), {"model": Path("k")})

        words = body.run_words(Path("/h/spec.yaml"))
        with mock.patch.dict(os.environ, {"OPENROUTER_API_KEY": "not-a-real-key"}):
            environment = body.environment

        over = words.index("--ro-bind")
        self.assertEqual(
            words[over + 1 : over + 3],
            ["/a/bundle.pem", str(SYSTEM_BUNDLE.resolve())],
        )
        self.assertEqual(words[-2:], ["--key", "model=k"])
        self.assertNotIn("OPENROUTER_API_KEY", environment)
        self.assertEqual(environment["HOME"], "/h")

    def test_a_name_of_its_own_is_in_the_bodys_table_of_hosts(self) -> None:
        names = {"door.test": "10.0.0.2"}
        body = Body(Path("/i"), Path("/h"), Path("/b"), names=names)

        words = body.run_words(Path("/h/spec.yaml"))

        over = words.index("/h/hosts")
        self.assertEqual(words[over - 1], "--ro-bind")
        self.assertEqual(words[over + 1], str(SYSTEM_HOSTS.resolve()))


if __name__ == "__main__":
    unittest.main()
