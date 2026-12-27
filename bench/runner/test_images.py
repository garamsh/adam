"""Tests of which images are built ahead of the runs."""

import tempfile
import unittest
from pathlib import Path

from runner.images import contexts


class ContextsTest(unittest.TestCase):
    def test_every_dockerfile_of_a_task_with_what_the_runner_adds(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            tasks, copies = Path(folder, "tasks"), Path(folder, "copies")
            for name in ("environment", "environment/toolserver", "tests", "wrong"):
                (tasks / "a" / name).mkdir(parents=True, exist_ok=True)
                (tasks / "a" / name / "Dockerfile").write_text("FROM x\n")
            (tasks / "a" / "task.toml").write_text("")

            found = list(contexts(tasks, copies))

            self.assertEqual(
                [str(x.relative_to(copies)) for x in found],
                ["a/environment", "a/environment/toolserver", "a/tests"],
            )
            self.assertIn("sudo", (found[0] / "Dockerfile").read_text())


if __name__ == "__main__":
    unittest.main()
