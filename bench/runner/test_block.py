"""Tests of a block and the pilot: the real judge, the gate and a fake model."""

import json
import signal
import tempfile
import threading
import unittest
from collections import Counter
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from itertools import pairwise
from pathlib import Path
from random import Random
from typing import ClassVar

from judge.records import Agent, End, RunId
from judge.rule import TASKS_OF_KIND, Kind, Verdict
from judge.state import Check
from runner import RunnerError, pilot
from runner.block import BlockRunner
from runner.execute import Executor, Stage, Task
from runner.fake_model import FakeModel, Reply
from runner.fake_trial import FakeTrial
from runner.gate import Gate, Upstream
from runner.journal import Journal, Record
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


class Recorded:
    """A checker that keeps what it was asked."""

    def __init__(self) -> None:
        self.asked: list[tuple[str, bool]] = []

    def check(self, task: str, *, solution: bool) -> Check:
        self.asked.append((task, solution))
        return Check.SOUND


class Fixture(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)
        self.journal = Journal(self.folder)
        self.model = FakeModel(lambda _: Reply())
        self.ledger: Ledger | None = None

    def executor(
        self,
        comparison: int,
        outcome: Callable[[Job], Finished] = lambda _: done,
        total: Usd = HUNDRED,
        kinds: dict[str, Kind] = KINDS,
    ) -> Executor:
        # As a runner that was stopped and started again.
        if self.ledger:
            self.ledger.close()
        ledger = self.ledger = Ledger(self.folder / "ledger.jsonl")
        self.addCleanup(ledger.close)
        upstream = Upstream(self.model.url, "key")
        gate = Gate(("127.0.0.1", 0), upstream, ledger, HAIKU_5_5, total)
        gate.serve_in_background()
        self.addCleanup(gate.server_close)
        self.addCleanup(gate.shutdown)
        limit = Usd(0.01)
        tasks = {name: Task(self.folder, 60, limit) for name in kinds}
        stage = Stage(comparison, tasks, VERSIONS, HAIKU_5_5.model)
        url = f"http://127.0.0.1:{gate.server_address[1]}"
        running = Executor(stage, gate, self.journal, FakeTrial(url, outcome))
        running.wait = 0
        return running

    def tearDown(self) -> None:
        self.model.shutdown()
        self.model.server_close()


# Every way the model does not answer a call that is not streamed.
SILENT = {
    "404": Reply(status=404),
    "429": Reply(status=429),
    "529": Reply(status=529),
    "no answer": Reply(dropped=True),
}
MENDS = {f"mend-{number:02}": Kind.MEND for number in range(6)}


def always(reply: Reply) -> Callable[[dict[str, object]], Reply]:
    return lambda _: reply


def in_turn(*replies: Reply) -> Callable[[dict[str, object]], Reply]:
    left = iter(replies)
    return lambda _: next(left)


def ends_as(end: Finished) -> Callable[[Job], Finished]:
    return lambda _: end


class CallsTwice(FakeTrial):
    def run(self, job: Job) -> Finished:
        super().run(job)
        return super().run(job)


class UnansweredTest(Fixture):
    def test_a_run_the_model_never_answered_is_of_the_place(self) -> None:
        outcomes = {
            Agent.ADAM: Finished(AgentEnd.DONE, 1, 0),
            Agent.CLAUDE_CODE: Finished(AgentEnd.FAILED, 1, 0),
        }
        for number, (name, reply) in enumerate(SILENT.items()):
            for agent, outcome in outcomes.items():
                with self.subTest(name, agent=agent):
                    self.model.reply = always(reply)
                    running = self.executor(pilot.PILOT, ends_as(outcome), kinds=MENDS)
                    run = RunId(f"mend-{number:02}", 1, 1, agent)

                    running.run(run)

                    end, _ = self.journal.ends(pilot.PILOT)[run]
                    self.assertEqual(end, End.COMPUTER_FAILED)
        silent = self.journal.never_answered(pilot.PILOT)
        summary = pilot.summary(self.journal.ends(pilot.PILOT), silent)
        self.assertEqual(summary.runs_the_model_never_answered, 8)
        self.assertIn('"provider_said": "529 ', self.journal.records.read_text())

    def test_a_run_that_ends_on_the_providers_errors_is_not_the_agents(self) -> None:
        wrong = Finished(AgentEnd.DONE, 1, 0)
        for number, (name, reply) in enumerate(SILENT.items()):
            with self.subTest(name):
                self.model.reply = in_turn(Reply(), reply)
                running = self.executor(pilot.PILOT, kinds=MENDS)
                assert isinstance(running.trial, FakeTrial)
                running.trial = CallsTwice(running.trial.gate_url, ends_as(wrong))
                run = RunId(f"mend-{number:02}", 1, 1, Agent.ADAM)

                running.run(run)

                end, _ = self.journal.ends(pilot.PILOT)[run]
                self.assertEqual(end, End.MODEL_API_DOWN)
        self.assertEqual(self.journal.never_answered(pilot.PILOT), 0)

    def test_no_run_begins_after_two_in_a_row_without_an_answer(self) -> None:
        self.model.reply = lambda _: Reply(status=404, text="no endpoint")
        running = self.executor(pilot.PILOT, kinds=MENDS)
        running.one_at_a_time = True

        left = running.do(pilot.to_do(running, MENDS))

        self.assertEqual(len(self.journal.ends(pilot.PILOT)), 2)
        self.assertEqual((left, running.put_off), ([], []))
        assert running.halted is not None
        self.assertIn("no endpoint", running.halted)

    def test_two_wrong_requests_in_a_row_stop_the_runs_too(self) -> None:
        self.model.reply = lambda _: Reply(status=400, text="bad field")
        running = self.executor(pilot.PILOT, kinds=MENDS)
        running.one_at_a_time = True

        running.do(pilot.to_do(running, MENDS))

        ends = self.journal.ends(pilot.PILOT)
        self.assertEqual([end for end, _ in ends.values()], [End.WRONG] * 2)
        assert running.halted is not None
        self.assertIn("bad field", running.halted)

    def test_pairs_that_run_together_stop_too(self) -> None:
        self.model.reply = lambda _: Reply(status=529)
        running = self.executor(pilot.PILOT, kinds=MENDS)

        running.do(pilot.to_do(running, MENDS))

        # At most the two pairs that were going.
        self.assertLessEqual(len(self.journal.ends(pilot.PILOT)), 4)
        self.assertIsNotNone(running.halted)

    def test_an_answer_between_two_silent_runs_stops_nothing(self) -> None:
        self.model.reply = in_turn(*[Reply(status=404), Reply()] * len(MENDS))
        running = self.executor(pilot.PILOT, kinds=MENDS)
        running.one_at_a_time = True

        running.do(pilot.to_do(running, MENDS))

        self.assertEqual(len(self.journal.ends(pilot.PILOT)), 12)
        self.assertIsNone(running.halted)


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
            # Adam behind on one task of each kind is neither passed nor stopped early.
            if job.run_id.agent is Agent.ADAM and job.run_id.task.endswith("-00"):
                reward = 0
            return Finished(AgentEnd.DONE, 1, reward)

        answer = self.block(self.executor(1, outcome)).run()
        self.assertIs(answer.verdict, Verdict.CONTINUE)
        self.assertEqual(len(self.journal.ends(1)), 240)
        self.assertEqual({run.run for run in answer.runs_to_do}, {3, 4})
        with self.assertRaisesRegex(RunnerError, "block 2 may begin at"):
            self.block(self.executor(1), NOON + timedelta(hours=1)).run()

    def test_long_work_runs_last_in_the_first_block(self) -> None:
        order: list[Kind] = []

        def outcome(job: Job) -> Finished:
            order.append(KINDS[job.run_id.task])
            return Finished(AgentEnd.DONE, 1, 1 if job.run_id.run == 1 else 0)

        self.block(self.executor(1, outcome)).run()

        long_runs = TASKS_OF_KIND[Kind.LONG] * 2 * len(Agent)
        self.assertEqual(len(order), 240)
        self.assertEqual(order[-long_runs:], [Kind.LONG] * long_runs)

    def test_no_long_work_is_run_once_there_is_no_hope(self) -> None:
        def outcome(job: Job) -> Finished:
            reward = 1 if job.run_id.run == 1 else 0
            if job.run_id.agent is Agent.ADAM and job.run_id.task.endswith(
                ("-00", "-01", "-02")
            ):
                reward = 0
            return Finished(AgentEnd.DONE, 1, reward)

        answer = self.block(self.executor(1, outcome)).run()

        self.assertIs(answer.verdict, Verdict.FAIL)
        self.assertEqual(len(self.journal.ends(1)), 220)
        self.assertNotIn(Kind.LONG, {KINDS[run.task] for run in self.journal.ends(1)})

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

    def ends_on_400(self, never_answered: RunId, answered_first: RunId) -> None:
        """A block in which two runs end on a request the provider calls wrong."""
        calls: Counter[str] = Counter()

        def reply(request: dict[str, object]) -> Reply:
            messages = request["messages"]
            assert isinstance(messages, list)
            run = str(messages[0]["content"])
            calls[run] += 1
            wrong = run == str(never_answered) or (
                run == str(answered_first) and calls[run] == 2
            )
            return Reply(status=400) if wrong else Reply()

        def outcome(job: Job) -> Finished:
            targets = (never_answered, answered_first)
            right = job.run_id.run == 1 and job.run_id not in targets
            return Finished(AgentEnd.DONE, 1, 1 if right else 0)

        self.model.reply = reply
        executor = self.executor(1, outcome)
        assert isinstance(executor.trial, FakeTrial)
        executor.trial = CallsTwice(executor.trial.gate_url, outcome)

        self.block(executor).run()

        ends = self.journal.ends(1)
        for run in (never_answered, answered_first):
            self.assertEqual(ends[run][0], End.WRONG)
        self.assertEqual({run.try_number for run in ends}, {1})
        self.assertEqual(len(ends), 240)

    def test_a_run_of_adam_that_ends_on_400_is_not_run_again(self) -> None:
        self.ends_on_400(
            RunId("mend-00", 1, 1, Agent.ADAM),
            RunId("mend-01", 1, 1, Agent.CLAUDE_CODE),
        )

    def test_a_run_of_claude_code_that_ends_on_400_is_not_run_again(self) -> None:
        self.ends_on_400(
            RunId("mend-00", 1, 1, Agent.CLAUDE_CODE),
            RunId("mend-01", 1, 1, Agent.ADAM),
        )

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
        assert self.ledger
        self.ledger.reserve(first.journal.name(1, cut), Usd(0.004), Usd(1), Usd(1))
        self.block(first).run()
        ends = self.journal.ends(1)
        self.assertEqual(ends[cut], (End.TESTS_NOT_RUN, 0.004))
        self.assertIn(RunId("mend-00", 1, 2, Agent.ADAM), ends)


class CheckTest(Fixture):
    def asked(self, end: End) -> list[tuple[str, bool]]:
        for agent in Agent:
            run = RunId("mend-00", 1, 1, agent)
            self.journal.record(Record(1, run, "1", "m", end, 1, 1, 0.001))
        checker = Recorded()
        judge = Judge(self.folder, self.folder, self.folder)
        runner = BlockRunner(self.executor(1), judge, checker, lambda: NOON, Random(1))
        runner.check("mend-00")
        return checker.asked

    def test_a_task_no_run_got_right_is_checked_with_its_solution(self) -> None:
        self.assertEqual(self.asked(End.WRONG), [("mend-00", True)])

    def test_a_task_every_run_got_right_is_checked_with_nothing(self) -> None:
        self.assertEqual(self.asked(End.RIGHT), [("mend-00", False)])


def pair(task: str) -> list[RunId]:
    return [RunId(task, 1, 1, agent) for agent in Agent]


class BudgetTest(Fixture):
    def test_no_pair_begins_that_the_budget_cannot_take(self) -> None:
        executor = self.executor(1, total=Usd(0.015))
        left = executor.do([pair("mend-00")])
        self.assertEqual(left, pair("mend-00"))
        self.assertEqual(self.journal.ends(1), {})
        self.assertEqual(self.model.requests, [])

    def test_a_run_that_the_budget_cuts_is_of_the_place(self) -> None:
        executor = self.executor(1, ends_as(Finished(AgentEnd.FAILED, 1, 0)), Usd(0))
        run = pair("mend-00")[0]

        executor.run(run)

        end, _ = self.journal.ends(1)[run]
        self.assertEqual(end, End.COMPUTER_FAILED)
        self.assertIn("budget of all runs", self.journal.records.read_text())

    def test_no_run_begins_while_the_machine_is_wanted(self) -> None:
        executor = self.executor(1)
        executor.held_back = lambda: True

        left = executor.do([pair("mend-00")])

        self.assertEqual((left, executor.put_off), ([], pair("mend-00")))
        self.assertEqual(self.journal.ends(1), {})
        self.assertEqual(self.model.requests, [])

    def test_the_run_that_goes_is_ended_and_the_next_waits(self) -> None:
        executor = self.executor(1)
        executor.one_at_a_time = True
        wanted = [False, False]
        executor.held_back = lambda: wanted.pop(0) if wanted else True

        executor.do([pair("mend-00"), pair("mend-01")])

        first, second = pair("mend-00")
        self.assertEqual(list(self.journal.ends(1)), [first])
        self.assertEqual(executor.put_off, [second, *pair("mend-01")])

    def test_the_limits_of_a_running_pair_are_held(self) -> None:
        executor = self.executor(1, total=Usd(0.03))
        self.assertTrue(executor.may_spend(0, pair("mend-00")))
        self.assertFalse(executor.may_spend(1, pair("mend-01")))

    def test_what_a_running_pair_spent_is_not_counted_twice(self) -> None:
        executor = self.executor(1, total=Usd(0.04))
        self.assertTrue(executor.may_spend(0, pair("mend-00")))
        name = executor.journal.name(1, pair("mend-00")[0])
        assert self.ledger
        self.ledger.reserve(name, Usd(0.004), Usd(1), Usd(1))
        self.assertTrue(executor.may_spend(1, pair("mend-01")))

    def test_two_pairs_run_at_once_and_the_two_of_a_pair_together(self) -> None:
        tasks = [f"mend-{number:02}" for number in range(4)]
        together = {task: threading.Barrier(2, timeout=10) for task in tasks}
        lock = threading.Lock()
        running, most = 0, 0

        def outcome(job: Job) -> Finished:
            nonlocal running, most
            with lock:
                running += 1
                most = max(most, running)
            together[job.run_id.task].wait()
            # Time for a third pair to begin, if nothing held it back.
            threading.Event().wait(0.1)
            with lock:
                running -= 1
            return done

        self.executor(1, outcome).do([pair(task) for task in tasks])
        self.assertEqual(most, 4)
        self.assertEqual({end for end, _ in self.journal.ends(1).values()}, {End.RIGHT})


class Regraded(FakeTrial):
    """Its test cannot be run with the agent, and later gives what `grades` holds."""

    def __init__(self, url: str, grades: list[float | None]) -> None:
        super().__init__(url, lambda _: Finished(AgentEnd.DONE, 7, None))
        self.grades = grades
        self.runs = 0

    def run(self, job: Job) -> Finished:
        self.runs += 1
        return super().run(job)

    def can_regrade(self, job: Job) -> bool:
        return True

    def regrade(self, job: Job) -> float | None:
        return self.grades.pop(0)


class BrokenTest(Fixture):
    KINDS: ClassVar = {"a": Kind.MEND}
    RUN = RunId("a", 1, 1, Agent.CLAUDE_CODE)

    def with_grades(self, *grades: float | None) -> tuple[Executor, Regraded]:
        running = self.executor(pilot.PILOT, kinds=self.KINDS)
        assert isinstance(running.trial, FakeTrial)
        trial = running.trial = Regraded(running.trial.gate_url, list(grades))
        return running, trial

    def test_a_computer_that_breaks_before_the_model_is_tried_again(self) -> None:
        running = self.executor(pilot.PILOT, kinds=self.KINDS)
        breaks = [True, True]

        class Flaky(FakeTrial):
            def run(self, job: Job) -> Finished:
                if breaks:
                    breaks.pop()
                    raise ComputerFailed("lease does not exist")
                return super().run(job)

        assert isinstance(running.trial, FakeTrial)
        running.trial = Flaky(running.trial.gate_url)

        running.do([[self.RUN]])

        end, _ = self.journal.ends(pilot.PILOT)[self.RUN]
        self.assertEqual(end, End.RIGHT)

    def test_a_test_that_breaks_is_run_again_without_the_agent(self) -> None:
        running, trial = self.with_grades(None, 1)

        running.do([[self.RUN]])

        end, _ = self.journal.ends(pilot.PILOT)[self.RUN]
        self.assertEqual((end, trial.runs, running.ungraded), (End.RIGHT, 1, []))

    def test_a_run_that_stays_ungraded_is_graded_by_the_next_start(self) -> None:
        running, _ = self.with_grades(None, None, None)
        running.do([[self.RUN]])
        self.assertEqual(running.ungraded, [self.RUN])
        self.assertEqual(self.journal.ends(pilot.PILOT), {})
        spent = running.gate.ledger.total()

        again, trial = self.with_grades(0)
        self.assertEqual(self.journal.recover(again.gate.ledger), [])
        again.do([[self.RUN]])

        end, cost = self.journal.ends(pilot.PILOT)[self.RUN]
        self.assertEqual((end, trial.runs, cost), (End.WRONG, 0, spent))
        self.assertEqual(again.gate.ledger.total(), spent)


class PilotTest(Fixture):
    def test_another_folder_counts_to_its_runs_their_own_money_only(self) -> None:
        run = RunId("mend-00", 1, 1, Agent.ADAM)
        self.executor(0).run(run)
        first = self.journal.ends(0)[run]

        self.journal = Journal(self.folder / "second")
        again = self.executor(0)
        again.run(run)

        self.assertEqual(self.journal.ends(0)[run], first)
        self.assertAlmostEqual(again.gate.ledger.total(), 2 * first[1])

    def test_a_folder_begun_without_a_mark_keeps_the_names_it_had(self) -> None:
        folder = self.folder / "begun-before"
        folder.mkdir()
        (folder / "starts.jsonl").write_text("{}\n")
        run = RunId("mend-00", 1, 1, Agent.ADAM)

        self.assertEqual(Journal(folder).name(0, run), "0/mend-00/1/1/adam")

    def test_a_run_that_memory_ran_out_on_is_of_the_place(self) -> None:
        running = self.executor(0)
        counted = iter([0, 1])
        running.killed = lambda: next(counted)
        run = RunId("mend-00", 1, 1, Agent.ADAM)

        running.run(run)

        end, cost = self.journal.ends(0)[run]
        self.assertEqual(end, End.COMPUTER_FAILED)
        self.assertEqual(running.gate.ledger.total(), cost)
        self.assertIn("memory ran out", self.journal.records.read_text())

    def test_what_a_cut_run_and_its_next_try_spent_is_counted_once(self) -> None:
        first = self.executor(0)
        cut = RunId("mend-00", 1, 1, Agent.ADAM)
        first.journal.start(0, cut, ADAM, HAIKU_5_5.model)
        assert self.ledger
        self.ledger.reserve(first.journal.name(0, cut), Usd(0.004), Usd(1), Usd(1))

        again = self.executor(0, kinds={"mend-00": Kind.MEND})
        again.do(pilot.to_do(again, {"mend-00": Kind.MEND}))

        ends = self.journal.ends(0)
        self.assertEqual(ends[cut], (End.TESTS_NOT_RUN, 0.004))
        self.assertIn(RunId("mend-00", 1, 2, Agent.ADAM), ends)
        self.assertAlmostEqual(
            again.gate.ledger.total(), sum(cost for _, cost in ends.values())
        )
        self.assertIn("the runner ended", self.journal.records.read_text())

    def test_a_stopped_stage_records_no_run_it_cut(self) -> None:
        running = self.executor(0)
        stopped, once = threading.Event(), threading.Lock()

        class Held(FakeTrial):
            def run(self, job: Job) -> Finished:
                if once.acquire(blocking=False):
                    main = threading.main_thread().ident or 0
                    signal.pthread_kill(main, signal.SIGINT)
                stopped.wait(10)
                return done

            def stop(self) -> None:
                stopped.set()

        running.trial = Held("")

        with self.assertRaises(KeyboardInterrupt):
            running.do(pilot.to_do(running, KINDS))

        self.assertTrue(stopped.is_set())
        self.assertEqual(self.journal.ends(0), {})
        self.assertTrue(self.journal.recover(running.gate.ledger))

    def test_a_run_the_place_failed_is_tried_again_after_a_restart(self) -> None:
        kinds = {"a": Kind.MEND}

        def outcome(job: Job) -> Finished:
            if job.run_id.agent is Agent.ADAM:
                raise ComputerFailed("no computer")
            return done

        first = self.executor(pilot.PILOT, outcome, kinds=kinds)
        first.do(pilot.to_do(first, kinds))
        again = self.executor(pilot.PILOT, kinds=kinds)
        self.assertEqual(pilot.to_do(again, kinds), [[RunId("a", 1, 2, Agent.ADAM)]])

    def test_the_limit_of_a_run_is_ten_times_the_middle_cost(self) -> None:
        ends = {
            RunId(task, 1, 1, Agent.CLAUDE_CODE): (End.RIGHT, cost)
            for task, cost in (("a", 0.001), ("b", 0.002), ("c", 0.009))
        }
        self.assertEqual(pilot.summary(ends).run_limit_usd, 0.02)

    def test_the_agent_that_goes_first_changes_from_task_to_task(self) -> None:
        executor = self.executor(pilot.PILOT)
        first = [pair[0].agent for pair in pilot.to_do(executor, KINDS)]
        self.assertTrue(all(a is not b for a, b in pairwise(first)))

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
