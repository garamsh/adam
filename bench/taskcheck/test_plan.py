"""The plan of the comparison names the scored tasks that are here, and their kinds."""

import tomllib
import unittest
from pathlib import Path

from judge.plan import parse_plan

BENCH = Path(__file__).resolve().parents[1]


class PlanTest(unittest.TestCase):
    def test_the_plan_is_the_scored_tasks_with_their_kinds(self) -> None:
        plan = parse_plan((BENCH / "plan.json").read_text(encoding="utf-8"))
        folders = {
            path.parent.name: tomllib.loads(path.read_text(encoding="utf-8"))[
                "metadata"
            ]["kind"]
            for path in (BENCH / "tasks").glob("*/task.toml")
        }
        self.assertEqual(
            {name: kind.value for name, kind in plan.tasks.items()}, folders
        )
