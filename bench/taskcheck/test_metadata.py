"""Tests of the metadata of task folders, and of the folders of this repository."""

import tempfile
import unittest
from pathlib import Path

from taskcheck import CheckError
from taskcheck.folders import ROOTS
from taskcheck.metadata import read_task

BENCH = Path(__file__).resolve().parent.parent
GOOD = """
[metadata]
kind = "mend"
language = "go"
expert_minutes = 10
source_url = "https://example.org/project"
source_commit = "0123456789012345678901234567890123456789"
licence = "MIT"

[agent]
timeout_sec = 3600

[environment]
network_mode = "no-network"
"""


class ReadTaskTest(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)
        (self.folder / "LICENSE").write_text("text")
        for name in ("one", "two"):
            (self.folder / "wrong" / name).mkdir(parents=True)
            (self.folder / "wrong" / name / "solve.sh").write_text("true")

    def write(self, text: str) -> None:
        (self.folder / "task.toml").write_text(text)

    def test_reads_a_complete_task(self) -> None:
        self.write(GOOD)
        self.assertEqual(read_task(self.folder).language, "go")

    def test_refuses_what_the_design_does_not_allow(self) -> None:
        changes = {
            "no source": ("source_url", "other"),
            "unknown kind": ('"mend"', '"repair"'),
            "unknown language": ('"go"', '"perl"'),
            "too short for an expert": ("= 10", "= 1"),
            "another time limit": ("3600", "900"),
            "an open network": ('"no-network"', '"public"'),
        }
        for name, (old, new) in changes.items():
            self.write(GOOD.replace(old, new))
            with self.subTest(name), self.assertRaises(CheckError):
                read_task(self.folder)

    def test_refuses_a_folder_without_a_licence(self) -> None:
        self.write(GOOD)
        (self.folder / "LICENSE").unlink()
        with self.assertRaises(CheckError):
            read_task(self.folder)

    def test_refuses_a_task_with_one_wrong_solution(self) -> None:
        self.write(GOOD)
        (self.folder / "wrong" / "two" / "solve.sh").unlink()
        with self.assertRaises(CheckError):
            read_task(self.folder)


class RepositoryTasksTest(unittest.TestCase):
    def test_every_folder_says_what_it_has_to(self) -> None:
        for root in ROOTS:
            for task in (BENCH / root).glob("*/task.toml"):
                with self.subTest(task.parent.name):
                    read_task(task.parent)


if __name__ == "__main__":
    unittest.main()
