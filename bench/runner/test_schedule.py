"""Tests of the order of the runs."""

import unittest
from datetime import UTC, datetime, timedelta
from random import Random

from judge.records import Agent, RunId
from judge.rule import Kind
from runner.schedule import (
    apart,
    before_long,
    block_of,
    earliest_start,
    pairs,
    pilot_order,
)

NOON = datetime(2027, 1, 1, 12, tzinfo=UTC)


class ScheduleTest(unittest.TestCase):
    def test_a_block_is_two_runs(self) -> None:
        self.assertEqual([block_of(run) for run in (1, 2, 3, 8)], [1, 1, 2, 4])

    def test_the_first_block_begins_at_once(self) -> None:
        self.assertEqual(earliest_start(NOON, []), NOON)

    def test_a_block_waits_six_hours_after_the_last_began(self) -> None:
        later = NOON + timedelta(hours=2)
        self.assertEqual(earliest_start(later, [NOON]), NOON + timedelta(hours=6))

    def test_a_block_keeps_three_hours_from_each_clock_time(self) -> None:
        next_day = NOON + timedelta(days=1, hours=1)
        self.assertEqual(
            earliest_start(next_day, [NOON]), NOON + timedelta(days=1, hours=3)
        )

    def test_clock_times_lie_apart_round_midnight(self) -> None:
        late = NOON.replace(hour=23)
        self.assertEqual(apart(late, NOON.replace(hour=1)), timedelta(hours=2))

    def test_the_two_agents_of_a_run_stay_together(self) -> None:
        runs = [
            RunId(task, run, 1, agent)
            for task in ("a", "b")
            for run in (1, 2)
            for agent in Agent
        ]
        grouped = pairs(runs, Random(1))
        self.assertEqual(len(grouped), 4)
        for pair in grouped:
            self.assertEqual({run.agent for run in pair}, set(Agent))
            self.assertEqual(len({(run.task, run.run) for run in pair}), 1)

    def test_long_work_waits_in_the_first_block_only(self) -> None:
        tasks = {"a": Kind.MEND, "c": Kind.LONG}
        for run, now in ((1, ["a"]), (2, ["a"]), (3, ["a", "c"])):
            runs = [RunId(task, run, 1, Agent.ADAM) for task in tasks]
            with self.subTest(run=run):
                self.assertEqual([x.task for x in before_long(runs, tasks)], now)
        left = [RunId("c", 1, 1, Agent.ADAM)]
        self.assertEqual(before_long(left, tasks), left)

    def test_the_pilot_begins_with_one_task_of_each_kind(self) -> None:
        tasks = {"a": Kind.MEND, "b": Kind.MEND, "c": Kind.LONG}
        self.assertEqual(pilot_order(tasks), ["a", "c", "b"])


if __name__ == "__main__":
    unittest.main()
