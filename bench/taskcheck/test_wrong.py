"""Tests of the copy of a task that runs one of its wrong solutions."""

import tempfile
import unittest
from pathlib import Path

from taskcheck.__main__ import with_solution


class WithSolutionTest(unittest.TestCase):
    def test_the_copy_holds_the_wrong_solution_alone(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            task = Path(temporary) / "task"
            for path, text in {
                "task.toml": "",
                "solution/right.patch": "right",
                "solution/solve.sh": "right",
                "wrong/lazy/solve.sh": "wrong",
            }.items():
                (task / path).parent.mkdir(parents=True, exist_ok=True)
                (task / path).write_text(text)
            copy = with_solution(task, task / "wrong" / "lazy", Path(temporary) / "out")
            self.assertEqual((copy / "solution" / "solve.sh").read_text(), "wrong")
            files = sorted(str(p.relative_to(copy)) for p in copy.rglob("*.*"))
            self.assertEqual(files, ["solution/solve.sh", "task.toml"])


if __name__ == "__main__":
    unittest.main()
