import json
import random
import subprocess
import sys
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

from judge.fields import InputError
from judge.plan import Plan, parse_plan
from judge.records import Agent, End, Record, RunId, parse_records
from judge.report import Report, judge
from judge.rule import Verdict
from judge.simulate import DESIGNS, WORLDS, compare, draw_tasks
from judge.state import (
    Check,
    Comparison,
    Ending,
    State,
    Versions,
    abandon,
    add_check,
    format_state,
    parse_state,
    settle,
    start,
)
from judge.test_rule import KINDS

NAMES = [f"task-{index:02}" for index in range(len(KINDS))]
ALL_SOUND = dict.fromkeys(NAMES, Check.SOUND)
PLAN = parse_plan(json.dumps({"tasks": dict(zip(NAMES, KINDS, strict=True))}))
COMMIT, OTHER_COMMIT = "1" * 40, "2" * 40
VERSIONS = Versions(COMMIT, "2.1.0", "model-20261007")

type Records = dict[RunId, Record]


def state_with(checks: dict[str, Check] | None = None) -> State:
    checked = ALL_SOUND if checks is None else checks
    return State((Comparison(VERSIONS, PLAN.digest, checks=checked),))


def verdict_on(records: Records, checks: dict[str, Check] | None = None) -> Report:
    return judge(PLAN, state_with(checks), records)


def records_up_to(runs: int, lost: int = 0, won: int = 0) -> Records:
    """Both agents do three tasks in four, but for one run in two of some tasks.

    Adam alone fails it in the lost ones, Claude Code alone in the won ones.
    """
    done = [name for index, name in enumerate(NAMES) if index % 4]
    fails_half = {
        Agent.ADAM: done[:lost],
        Agent.CLAUDE_CODE: done[lost : lost + won],
    }
    return {
        RunId(name, run, 1, agent): Record(
            End.RIGHT
            if name in done and not (name in fails_half[agent] and run % 2)
            else End.WRONG,
            seconds=600.0,
            cost_usd=0.03,
        )
        for name in NAMES
        for run in range(1, runs + 1)
        for agent in Agent
    }


def fail_by_place(records: Records, run_id: RunId) -> None:
    records[run_id] = Record(End.COMPUTER_FAILED, 0.0, 0.0)


class VerdictOnRecords(unittest.TestCase):
    def assert_verdict(self, report: Report, verdict: Verdict) -> None:
        self.assertIs(report.verdict, verdict, report)

    def test_no_records_ask_for_the_first_two_runs_of_each_task(self) -> None:
        report = verdict_on({})
        self.assert_verdict(report, Verdict.CONTINUE)
        self.assertEqual(set(report.runs_to_do), set(records_up_to(2)))

    def test_an_equal_adam_passes_after_two_runs(self) -> None:
        report = verdict_on(records_up_to(2))
        self.assert_verdict(report, Verdict.PASS)
        assert report.all_tasks is not None
        self.assertEqual(report.all_tasks.look, 1)

    def test_a_close_result_asks_for_the_next_two_runs_without_numbers(self) -> None:
        report = verdict_on(records_up_to(2, lost=8))
        self.assert_verdict(report, Verdict.CONTINUE)
        self.assertEqual({run_id.run for run_id in report.runs_to_do}, {3, 4})
        self.assertIsNone(report.all_tasks)

    def test_a_close_result_fails_after_the_last_look(self) -> None:
        report = verdict_on(records_up_to(8, lost=8))
        self.assert_verdict(report, Verdict.FAIL)
        assert report.all_tasks is not None
        self.assertEqual(report.all_tasks.look, 4)
        self.assertIn("success", report.all_tasks.broken_rules)

    def test_runs_after_the_deciding_look_change_nothing_and_are_counted(self) -> None:
        later = {i: r for i, r in records_up_to(8).items() if i.run > 2}
        for lost, verdict in ((20, Verdict.FAIL), (0, Verdict.PASS)):
            records = records_up_to(2, lost=lost)
            self.assert_verdict(verdict_on(records), verdict)
            report = verdict_on(records | later)
            self.assert_verdict(report, verdict)
            self.assertEqual(report.runs_not_counted, len(later))

    def test_only_a_right_end_counts_as_right(self) -> None:
        runs_right: dict[End, int | None] = {}
        for end in End:
            records = records_up_to(8)
            changed = RunId(NAMES[1], 1, 1, Agent.ADAM)
            records[changed] = Record(end, 600.0, 0.03)
            report = verdict_on(records)
            if report.all_tasks is None:
                self.assertIs(report.verdict, Verdict.CONTINUE)
                self.assertEqual({i.try_number for i in report.runs_to_do}, {2})
                runs_right[end] = None
            else:
                runs_right[end] = round(report.all_tasks.measures.success * 60 * 2)
        self.assertEqual(
            runs_right,
            {
                End.RIGHT: 0,
                End.WRONG: -1,
                End.TIME_LIMIT: -1,
                End.COST_LIMIT: -1,
                End.CRASH: -1,
                End.COMPUTER_FAILED: None,
                End.MODEL_API_DOWN: None,
                End.TESTS_NOT_RUN: None,
            },
        )

    def test_a_kind_cut_off_in_half_of_its_runs_holds_a_pass_back(self) -> None:
        kind = [name for name, of in PLAN.tasks.items() if of == "long"]
        for end, held in (
            (End.TIME_LIMIT, True),
            (End.COST_LIMIT, True),
            (None, False),
        ):
            records = records_up_to(8)
            for name in kind:
                for run in range(1, 9):
                    for agent in Agent:
                        cut = end if end and run % 2 else End.WRONG
                        records[RunId(name, run, 1, agent)] = Record(cut, 600.0, 0.03)
            report = verdict_on(records)
            assert report.all_tasks is not None
            with self.subTest(end=end):
                self.assert_verdict(report, Verdict.FAIL if held else Verdict.PASS)
                self.assertEqual("limits" in report.all_tasks.broken_rules, held)

    def test_another_plan_than_the_one_begun_with_is_refused(self) -> None:
        other = Plan(PLAN.tasks, "other")
        with self.assertRaisesRegex(InputError, "not the one"):
            judge(other, state_with(), records_up_to(2))


def without_long_work(records: Records) -> Records:
    return {
        run_id: record
        for run_id, record in records.items()
        if PLAN.tasks[run_id.task] != "long"
    }


class BeforeLongWork(unittest.TestCase):
    def test_a_hopeless_adam_fails_with_no_numbers_and_no_long_run(self) -> None:
        report = verdict_on(without_long_work(records_up_to(2, lost=20)), {})
        self.assertEqual(report, Report(Verdict.FAIL, report.reason))

    def test_nothing_is_said_while_a_run_of_the_other_work_is_missing(self) -> None:
        records = without_long_work(records_up_to(2, lost=20))
        del records[RunId(NAMES[1], 2, 1, Agent.ADAM)]
        self.assertIs(verdict_on(records).verdict, Verdict.CONTINUE)

    def test_an_equal_adam_goes_on_to_the_long_work_and_no_further(self) -> None:
        report = verdict_on(without_long_work(records_up_to(2)))
        self.assertIs(report.verdict, Verdict.CONTINUE)
        long_work = set(records_up_to(2)) - set(without_long_work(records_up_to(2)))
        self.assertEqual(set(report.runs_to_do), long_work)


class FailuresOfThePlace(unittest.TestCase):
    def test_the_pair_is_done_again_by_both_agents(self) -> None:
        records = records_up_to(2)
        fail_by_place(records, RunId(NAMES[1], 2, 1, Agent.ADAM))
        report = verdict_on(records)
        self.assertIs(report.verdict, Verdict.CONTINUE)
        again = [RunId(NAMES[1], 2, 2, agent) for agent in Agent]
        self.assertEqual(report.runs_to_do, again)
        for run_id in again:
            records[run_id] = Record(End.RIGHT, 600.0, 0.03)
        self.assertIs(verdict_on(records).verdict, Verdict.PASS)

    def test_a_pair_that_counts_is_not_done_again(self) -> None:
        records = records_up_to(2)
        records[RunId(NAMES[0], 1, 2, Agent.ADAM)] = Record(End.RIGHT, 600.0, 0.03)
        with self.assertRaisesRegex(InputError, "without a failure of the place"):
            verdict_on(records)

    def test_more_than_one_run_in_twenty_asks_for_all_runs_again(self) -> None:
        records = records_up_to(2)
        for run_id in sorted(records)[:12]:
            fail_by_place(records, run_id)
        self.assertIs(verdict_on(records).verdict, Verdict.CONTINUE)
        fail_by_place(records, sorted(records)[12])
        self.assertIs(verdict_on(records).verdict, Verdict.RERUN_PLACE)

    def test_failures_in_later_runs_do_not_count_at_an_earlier_look(self) -> None:
        records = records_up_to(4)
        later = [run_id for run_id in sorted(records) if run_id.run > 2]
        for run_id in later[:20]:
            fail_by_place(records, run_id)
        self.assertIs(verdict_on(records).verdict, Verdict.PASS)


class BrokenTasks(unittest.TestCase):
    def test_a_pass_waits_for_the_check_of_tasks_that_always_end_alike(self) -> None:
        records = records_up_to(2)
        records[RunId(NAMES[1], 1, 1, Agent.ADAM)] = Record(End.WRONG, 600.0, 0.03)
        report = verdict_on(records, {})
        self.assertIs(report.verdict, Verdict.CONTINUE)
        self.assertEqual(report.tasks_to_check, [n for n in NAMES if n != NAMES[1]])
        self.assertIsNone(report.all_tasks)
        checks = dict.fromkeys(report.tasks_to_check, Check.SOUND)
        self.assertIs(verdict_on(records, checks).verdict, Verdict.PASS)

    def test_a_pass_has_to_hold_without_the_broken_tasks_too(self) -> None:
        records = records_up_to(8, lost=5, won=5)
        self.assertIs(verdict_on(records).verdict, Verdict.PASS)
        won = [name for index, name in enumerate(NAMES) if index % 4][5:10]
        checks = ALL_SOUND | dict.fromkeys(won, Check.BROKEN)
        report = verdict_on(records, checks)
        self.assertIs(report.verdict, Verdict.FAIL)
        assert report.without_broken_tasks is not None
        self.assertEqual(report.without_broken_tasks.measures.tasks, 55)
        self.assertIn("success", report.without_broken_tasks.broken_rules)

    def test_fewer_than_forty_sound_tasks_are_no_pass(self) -> None:
        for broken, verdict in ((20, Verdict.PASS), (21, Verdict.FAIL)):
            checks = ALL_SOUND | dict.fromkeys(NAMES[:broken], Check.BROKEN)
            report = verdict_on(records_up_to(8), checks)
            with self.subTest(broken=broken):
                self.assertIs(report.verdict, verdict)


class CountOfAttempts(unittest.TestCase):
    def attempt_after(self, *endings: Ending) -> int:
        ended = [Comparison(VERSIONS, "plan", ending) for ending in endings]
        return State((*ended, Comparison(VERSIONS, "plan"))).attempt

    def test_what_counts_as_an_attempt(self) -> None:
        for endings, attempt in (
            ((), 1),
            ((Ending.FAIL,), 2),
            ((Ending.ABANDONED,), 2),
            ((Ending.FAIL, Ending.ABANDONED), 3),
            ((Ending.RERUN_PLACE, Ending.RERUN_PLACE), 1),
            ((Ending.RERUN_TASKS,), 1),
            ((Ending.RERUN_TASKS, Ending.RERUN_TASKS), 2),
            ((Ending.RERUN_TASKS, Ending.FAIL, Ending.RERUN_TASKS), 3),
            ((Ending.FAIL, Ending.PASS), 1),
            ((Ending.RERUN_TASKS, Ending.PASS, Ending.RERUN_TASKS), 1),
        ):
            with self.subTest(endings=endings):
                self.assertEqual(self.attempt_after(*endings), attempt)

    def test_the_verdict_uses_the_attempt_of_the_state(self) -> None:
        records = records_up_to(8, lost=5, won=1)
        first = verdict_on(records)
        self.assertIs(first.verdict, Verdict.PASS)
        failed = Comparison(Versions(OTHER_COMMIT, "", ""), "", Ending.FAIL)
        state = State((failed, *state_with().comparisons))
        report = judge(PLAN, state, records)
        self.assertIs(report.verdict, Verdict.FAIL)
        assert report.all_tasks is not None
        self.assertEqual(report.all_tasks.attempt, 2)
        unchecked = State((failed, *state_with({}).comparisons))
        report = judge(PLAN, unchecked, records_up_to(2, lost=5, won=1))
        self.assertIs(report.verdict, Verdict.CONTINUE)
        self.assertEqual(report.tasks_to_check, [])

    def test_a_commit_that_did_not_pass_is_not_compared_again(self) -> None:
        for ending, refused in (
            (Ending.FAIL, True),
            (Ending.ABANDONED, True),
            (Ending.RERUN_PLACE, False),
        ):
            state = State((Comparison(VERSIONS, "plan", ending),))
            with self.subTest(ending=ending):
                if refused:
                    with self.assertRaisesRegex(InputError, "did not pass"):
                        start(state, VERSIONS, "plan")
                else:
                    self.assertEqual(start(state, VERSIONS, "plan").number, 2)
                other = replace(VERSIONS, adam=OTHER_COMMIT)
                self.assertEqual(start(state, other, "plan").number, 2)

    def test_an_open_comparison_is_abandoned_before_the_next(self) -> None:
        state = start(State(), VERSIONS, "plan")
        other = replace(VERSIONS, adam=OTHER_COMMIT)
        with self.assertRaisesRegex(InputError, "is open"):
            start(state, other, "plan")
        self.assertEqual(start(abandon(state), other, "plan").attempt, 2)

    def test_tasks_of_the_wrong_difficulty_are_changed(self) -> None:
        state = State((Comparison(VERSIONS, "plan", Ending.RERUN_TASKS),))
        with self.assertRaisesRegex(InputError, "change them"):
            start(state, VERSIONS, "plan")
        self.assertEqual(start(state, VERSIONS, "changed").attempt, 1)

    def test_a_third_attempt_is_refused(self) -> None:
        for endings, refused in (
            ((Ending.FAIL,), False),
            ((Ending.FAIL, Ending.RERUN_PLACE), False),
            ((Ending.FAIL, Ending.RERUN_TASKS), False),
            ((Ending.FAIL, Ending.PASS), False),
            ((Ending.FAIL, Ending.FAIL), True),
            ((Ending.FAIL, Ending.ABANDONED), True),
            ((Ending.FAIL, Ending.RERUN_TASKS, Ending.RERUN_TASKS), True),
            ((Ending.FAIL, Ending.FAIL, Ending.RERUN_PLACE), True),
        ):
            state = State(tuple(Comparison(VERSIONS, "plan", e) for e in endings))
            versions = replace(VERSIONS, adam=OTHER_COMMIT)
            with self.subTest(endings=endings):
                if refused:
                    with self.assertRaisesRegex(InputError, "2 attempts did not pass"):
                        start(state, versions, "changed")
                else:
                    begun = start(state, versions, "changed")
                    self.assertEqual(begun.number, len(endings) + 1)

    def test_a_commit_is_given_by_its_full_name(self) -> None:
        for adam in (COMMIT[:7], COMMIT + "1", "v0.1.0"):
            with (
                self.subTest(adam=adam),
                self.assertRaisesRegex(InputError, "full name"),
            ):
                start(State(), replace(VERSIONS, adam=adam), "plan")

    def test_the_same_tasks_in_another_spelling_are_the_same_plan(self) -> None:
        backwards = dict(reversed(list(PLAN.tasks.items())))
        respelled = parse_plan(json.dumps({"tasks": backwards}, indent=4))
        self.assertEqual(respelled.digest, PLAN.digest)
        renamed = {name.replace("00", "99"): kind for name, kind in PLAN.tasks.items()}
        changed = parse_plan(json.dumps({"tasks": renamed}))
        self.assertNotEqual(changed.digest, PLAN.digest)

    def test_an_end_is_never_changed(self) -> None:
        failed = settle(start(State(), VERSIONS, "plan"), Verdict.FAIL)
        self.assertIs(settle(failed, Verdict.FAIL).last.ending, Ending.FAIL)
        for verdict in (Verdict.PASS, Verdict.CONTINUE):
            with self.assertRaisesRegex(InputError, "ended with fail"):
                settle(failed, verdict)
        with self.assertRaisesRegex(InputError, "has ended"):
            abandon(failed)


class Files(unittest.TestCase):
    LINE = (
        '{"comparison": 1, "task": "task-01", "agent": "adam", "run": 1, "try": 1,'
        ' "version": "COMMIT", "model": "model-20261007", "end": "right",'
        ' "seconds": 1.5, "model_calls": 3, "cost_usd": 0.2}'
    ).replace("COMMIT", COMMIT)

    def test_a_line_is_read_as_one_run(self) -> None:
        self.assertEqual(
            parse_records([self.LINE], PLAN, state_with()),
            {RunId("task-01", 1, 1, Agent.ADAM): Record(End.RIGHT, 1.5, 0.2)},
        )

    def test_a_line_that_breaks_the_format_is_refused(self) -> None:
        for old, new, reason in (
            ("task-01", "task-99", "not in the plan"),
            ('"adam"', '"codex"', "none of"),
            ('"adam"', '"claude-code"', "not the version"),
            (COMMIT, OTHER_COMMIT, "not the version"),
            ("model-20261007", "model-20261101", "not the model"),
            ('"comparison": 1', '"comparison": 2', "not a run of comparison 1"),
            ('"run": 1', '"run": 0', "whole number"),
            ('"run": 1', '"run": true', "whole number"),
            ('"run": 1', '"run": 9', "after the last look"),
            ('"right"', '"fine"', "none of"),
            ("1.5", "NaN", "finite"),
            ("1.5", "1" + "0" * 400, "too large"),
            ("1.5", "0", "took no time"),
            ("0.2", "-1", "finite"),
            ("0.2", '"0.2"', "not a number"),
            ('"model_calls": 3, ', "", "whole number"),
            ('"try"', '"retry"', "unknown fields"),
            ('"right"', '"wrong", "end": "right"', "stands twice"),
            ("{", "", "not JSON"),
        ):
            with self.subTest(new=new[:40]):
                self.assertIn(old, self.LINE)
                with self.assertRaisesRegex(InputError, reason):
                    line = self.LINE.replace(old, new, 1)
                    parse_records([line], PLAN, state_with())

    def test_cost_and_model_calls_agree_whatever_the_end(self) -> None:
        free = {End.RIGHT, End.COST_LIMIT}
        for end in End:
            for calls, cost, reason in (
                (3, 0.2, None),
                (3, 0, "do not agree"),
                (0, 0.2, "do not agree"),
                (0, 0, "without the model" if end in free else None),
            ):
                line = (
                    self.LINE.replace('"right"', f'"{end}"')
                    .replace('"model_calls": 3', f'"model_calls": {calls}')
                    .replace("0.2", str(cost))
                )
                with self.subTest(end=end, calls=calls, cost=cost):
                    if reason:
                        with self.assertRaisesRegex(InputError, reason):
                            parse_records([line], PLAN, state_with())
                    else:
                        (record,) = parse_records([line], PLAN, state_with()).values()
                        self.assertEqual(record, Record(end, 1.5, cost))

    def test_a_run_with_two_records_is_refused(self) -> None:
        with self.assertRaisesRegex(InputError, "line 2: this run has a record"):
            parse_records([self.LINE, self.LINE], PLAN, state_with())

    def test_a_plan_without_the_sixty_tasks_of_the_eight_kinds_is_refused(self) -> None:
        tasks = {name: str(kind) for name, kind in PLAN.tasks.items()}
        self.assertEqual(len(parse_plan(json.dumps({"tasks": tasks})).tasks), 60)
        for changed in (
            {name: kind for name, kind in tasks.items() if name != NAMES[0]},
            tasks | {"task-60": "mend"},
            dict.fromkeys(tasks, "mend"),
        ):
            with self.assertRaisesRegex(InputError, "tasks of each kind"):
                parse_plan(json.dumps({"tasks": changed}))

    def test_a_task_that_stands_twice_in_the_plan_is_refused(self) -> None:
        with self.assertRaisesRegex(InputError, "stands twice"):
            parse_plan('{"tasks": {"a": "mend", "a": "long"}}')

    def test_a_state_is_read_back_as_it_was_written(self) -> None:
        state = State(
            (
                Comparison(VERSIONS, "plan", Ending.RERUN_TASKS),
                Comparison(VERSIONS, "other", checks={"task-01": Check.BROKEN}),
            )
        )
        self.assertEqual(parse_state(format_state(state)), state)


class CommandLine(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.plan = Path(folder.name, "plan.json")
        self.state = Path(folder.name, "state.json")
        self.records = Path(folder.name, "records.jsonl")
        self.plan.write_text(json.dumps({"tasks": dict(PLAN.tasks)}))

    def judge(self, command: str, *more: object) -> subprocess.CompletedProcess[str]:
        words = [command, self.plan, self.state, *more]
        return subprocess.run(
            [sys.executable, "-m", "judge", *map(str, words)],
            cwd=Path(__file__).parent.parent,
            capture_output=True,
            text=True,
            check=False,
        )

    def start(self, stability: str = "passed") -> subprocess.CompletedProcess[str]:
        versions = (f"--adam={COMMIT}", "--claude-code=2.1.0", "--model=model-20261007")
        return self.judge("start", *versions, f"--stability={stability}")

    def write_records(self, records: Records) -> None:
        self.records.write_text(
            "".join(
                json.dumps(
                    {
                        "comparison": 1,
                        "task": i.task,
                        "agent": i.agent,
                        "run": i.run,
                        "try": i.try_number,
                        "version": COMMIT if i.agent is Agent.ADAM else "2.1.0",
                        "model": "model-20261007",
                        "end": record.end,
                        "seconds": record.seconds,
                        "model_calls": 5,
                        "cost_usd": record.cost_usd,
                    }
                )
                + "\n"
                for i, record in records.items()
            )
        )

    def test_a_comparison_from_its_start_over_the_checks_to_its_pass(self) -> None:
        begun = self.start()
        self.assertEqual(json.loads(begun.stdout), {"comparison": 1, "attempt": 1})
        records = records_up_to(2)
        records[RunId(NAMES[1], 1, 1, Agent.ADAM)] = Record(End.WRONG, 600.0, 0.03)
        self.write_records(records)
        open_state = parse_state(self.state.read_text())
        for name in NAMES[2:]:
            open_state = add_check(open_state, name, Check.SOUND)
        self.state.write_text(format_state(open_state))
        asked = json.loads(self.judge("verdict", self.records).stdout)
        self.assertEqual(asked["verdict"], "continue")
        self.assertEqual(asked["tasks_to_check"], [NAMES[0]])
        refused = self.judge("check", self.records, NAMES[1], "sound")
        self.assertEqual(refused.returncode, 2)
        self.assertIn("no check of task-01", refused.stderr)
        self.judge("check", self.records, NAMES[0], "sound")
        done = self.judge("verdict", self.records)
        self.assertEqual((done.returncode, done.stderr), (0, ""))
        self.assertEqual(json.loads(done.stdout)["verdict"], "pass")
        self.assertIs(parse_state(self.state.read_text()).last.ending, Ending.PASS)

    def test_a_failed_stability_test_begins_nothing(self) -> None:
        refused = self.start("failed")
        self.assertEqual(refused.returncode, 2)
        self.assertFalse(self.state.exists())
        self.assertEqual(self.start().returncode, 0)
        self.assertTrue(self.state.exists())

    def test_an_abandoned_comparison_is_written_down(self) -> None:
        self.start()
        self.assertEqual(self.judge("abandon").returncode, 0)
        self.assertIs(parse_state(self.state.read_text()).last.ending, Ending.ABANDONED)

    def test_a_broken_file_ends_with_an_error_and_changes_no_state(self) -> None:
        self.start()
        before = self.state.read_text()
        self.records.write_text("{}\n")
        done = self.judge("verdict", self.records)
        self.assertEqual((done.returncode, done.stdout), (2, ""))
        self.assertIn("records line 1", done.stderr)
        self.assertEqual(self.state.read_text(), before)


class Simulation(unittest.TestCase):
    def test_its_runs_written_as_records_get_the_same_verdict(self) -> None:
        design = DESIGNS["chosen"]
        seen = set()
        for number in range(12):
            world = WORLDS["same" if number % 2 else "10 worse"]
            outcome = compare(random.Random(number), design, world, attempt=1)
            rng = random.Random(number)
            drawn = list(draw_tasks(rng, world, design.tasks))
            records: Records = {}
            done = 0
            for look in design.rule.looks:
                luck = rng.gauss(0, world.block_spread)
                for name, (_, adam, claude) in zip(NAMES, drawn, strict=True):
                    for run in range(done + 1, look.runs + 1):
                        for agent, truth, its_luck in (
                            (Agent.ADAM, adam, luck),
                            (Agent.CLAUDE_CODE, claude, 0.0),
                        ):
                            right, cost, seconds = truth.run(rng, its_luck)
                            records[RunId(name, run, 1, agent)] = Record(
                                End.RIGHT if right else End.WRONG, seconds, cost
                            )
                done = look.runs
            report = verdict_on(records)
            self.assertIs(report.verdict, outcome.verdict)
            if outcome.stopped_before_long:
                self.assertIsNone(report.all_tasks)
            else:
                assert report.all_tasks is not None
                look = design.rule.looks[report.all_tasks.look - 1]
                self.assertEqual(look.runs, outcome.runs)
            seen.add((outcome.verdict, outcome.stopped_before_long))
        self.assertEqual(
            seen, {(Verdict.PASS, False), (Verdict.FAIL, False), (Verdict.FAIL, True)}
        )


if __name__ == "__main__":
    unittest.main()
