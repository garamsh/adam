"""Tests of a block and the pilot: the real judge, the gate and a fake model."""

import json
import tempfile
import unittest
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from pathlib import Path
from random import Random

from judge.records import Agent, End, RunId
from judge.rule import TASKS_OF_KIND, Kind, Verdict
from judge.state import Check
from runner import RunnerError, pilot
from runner.block import BlockRunner
from runner.execute import Executor, Stage, Task
from runner.fake_model import FakeModel, Reply
from runner.fake_trial import FakeTrial
from runner.gate import Gate, Upstream
from runner.journal import Journal, run_name
from runner.judging import Judge
from runner.ledger import Ledger
from runner.prices import HAIKU_5_5, Usd
from runner.trial import AgentEnd, ComputerFailed, Finished, Job

NOON = datetime(2027, 1, 1, 12, tzinfo=UTC)
ADAM = "a" * 40
KINDS = {
    f"{kind.value}-{number:02}": kind
    for kind, count in TASKS_OF_KIND.items()
    for number in range(count)
}
HUNDRED = Usd(100)
VERSIONS = {Agent.ADAM: ADAM, Agent.CLAUDE_CODE: "3.0.0"}
done = Finished(AgentEnd.DONE, 1, 1)


class NoChecks:
    def check(self, task: str, *, solution: bool) -> Check:
        return Check.SOUND


class Fixture(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)
        self.journal = Journal(self.folder)
        self.model = FakeModel(lambda _: Reply())

    def executor(
        self,
        comparison: int,
        outcome: Callable[[Job], Finished] = lambda _: done,
        total: Usd = HUNDRED,
        kinds: dict[str, Kind] = KINDS,
    ) -> Executor:
        ledger = Ledger(self.folder / "ledger.jsonl")
        upstream = Upstream(self.model.url, "key")
        gate = Gate(("127.0.0.1", 0), upstream, ledger, HAIKU_5_5, total)
        gate.serve_in_background()
        self.addCleanup(gate.server_close)
        self.addCleanup(gate.shutdown)
        limit = Usd(0.01)
        tasks = {name: Task(self.folder, 60, limit) for name in kinds}
        stage = Stage(comparison, tasks, VERSIONS, HAIKU_5_5.model)
        url = f"http://127.0.0.1:{gate.server_address[1]}"
        return Executor(stage, gate, self.journal, FakeTrial(url, outcome))

    def tearDown(self) -> None:
        self.model.shutdown()
        self.model.server_close()


class BlockTest(Fixture):
    def setUp(self) -> None:
        super().setUp()
        plan = self.folder / "plan.json"
        plan.write_text(json.dumps({"tasks": KINDS}))
        state = self.folder / "state.json"
        self.judge = Judge(plan, state, self.journal.records)
        self.judge.command(
            "start",
            *self.judge.files(),
            f"--adam={ADAM}",
            "--claude-code=3.0.0",
            f"--model={HAIKU_5_5.model}",
            "--stability=passed",
        )

    def block(self, executor: Executor, now: datetime = NOON) -> BlockRunner:
        return BlockRunner(executor, self.judge, NoChecks(), lambda: now, Random(1))

    def test_a_block_does_every_run_the_judge_asks_for(self) -> None:
        def outcome(job: Job) -> Finished:
            # Mixed ends of each task, so that the judge wants no check.
            reward = 1 if job.run_id.run == 1 else 0
            # A slow Adam is neither passed nor stopped early.
            seconds = 2 if job.run_id.agent is Agent.ADAM else 1
            return Finished(AgentEnd.DONE, seconds, reward)

        answer = self.block(self.executor(1, outcome)).run()
        self.assertIs(answer.verdict, Verdict.CONTINUE)
        self.assertEqual(len(self.journal.ends(1)), 240)
        self.assertEqual({run.run for run in answer.runs_to_do}, {3, 4})
        with self.assertRaisesRegex(RunnerError, "block 2 may begin at"):
            self.block(self.executor(1), NOON + timedelta(hours=1)).run()

    def test_a_failure_of_the_place_is_redone_for_both_agents(self) -> None:
        broken = RunId("mend-00", 1, 1, Agent.ADAM)

        def outcome(job: Job) -> Finished:
            if job.run_id == broken:
                raise ComputerFailed("no computer")
            return Finished(AgentEnd.DONE, 1, 1 if job.run_id.run == 1 else 0)

        self.block(self.executor(1, outcome)).run()
        ends = self.journal.ends(1)
        self.assertEqual(ends[broken], (End.COMPUTER_FAILED, ends[broken][1]))
        for agent in Agent:
            self.assertIn(RunId("mend-00", 1, 2, agent), ends)
        self.assertEqual(len(ends), 242)

    def test_a_budget_that_cannot_take_a_pair_stops_before_it(self) -> None:
        executor = self.executor(1, total=Usd(0.05))
        answer = self.block(executor).run()
        ends = self.journal.ends(1)
        self.assertGreater(len(ends), 0)
        self.assertEqual({end for end, _ in ends.values()}, {End.RIGHT})
        self.assertEqual(len(ends) + len(answer.runs_to_do), 240)
        self.assertLessEqual(executor.gate.ledger.total(), 0.05)

    def test_a_run_cut_off_with_the_runner_is_recorded_and_redone(self) -> None:
        cut = RunId("mend-00", 1, 1, Agent.ADAM)
        first = self.executor(1)
        first.journal.start(1, cut, ADAM, HAIKU_5_5.model)
        ledger = first.gate.ledger
        ledger.reserve(run_name(1, cut), Usd(0.004), Usd(1), Usd(1))
        self.block(first).run()
        ends = self.journal.ends(1)
        self.assertEqual(ends[cut], (End.TESTS_NOT_RUN, 0.004))
        self.assertIn(RunId("mend-00", 1, 2, Agent.ADAM), ends)


class PilotTest(Fixture):
    def test_each_task_runs_once_for_each_agent_and_the_summary_counts(self) -> None:
        kinds = {"b": Kind.MEND, "a": Kind.LONG}
        executor = self.executor(pilot.PILOT, total=pilot.TOTAL_LIMIT, kinds=kinds)
        executor.do(pilot.to_do(executor, kinds))
        self.assertEqual(pilot.to_do(executor, kinds), [])
        summary = pilot.summary(self.journal.ends(pilot.PILOT))
        self.assertEqual(summary.runs, 4)
        self.assertIsNotNone(summary.run_limit_usd)
        assert summary.run_limit_usd is not None
        self.assertAlmostEqual(summary.run_limit_usd, 10 * 15 / 1_000_000)


if __name__ == "__main__":
    unittest.main()
