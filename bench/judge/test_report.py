import json
import random
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from judge.records import (
    Agent,
    Check,
    End,
    InputError,
    Plan,
    Record,
    RunId,
    parse_plan,
    parse_records,
)
from judge.report import Report, judge
from judge.rule import RULE, Verdict
from judge.simulate import DESIGNS, SEED, WORLDS, compare, draw_tasks
from judge.test_rule import KINDS

NAMES = [f"task-{index:02}" for index in range(len(KINDS))]
ALL_SOUND = dict.fromkeys(NAMES, Check.SOUND)

type Records = dict[RunId, Record]


def plan_with(
    checks: dict[str, Check] | None = None,
    *,
    attempt: int = 1,
    stability_passed: bool = True,
) -> Plan:
    tasks = dict(zip(NAMES, KINDS, strict=True))
    return Plan(
        attempt, stability_passed, tasks, ALL_SOUND if checks is None else checks
    )


def records_up_to(runs: int, lost_by_adam: int = 0) -> Records:
    """Both agents do three tasks in four, but Adam loses some of them."""
    lost = [name for index, name in enumerate(NAMES) if index % 4][::3][:lost_by_adam]
    return {
        RunId(name, run, 1, agent): Record(
            End.WRONG
            if index % 4 == 0 or (agent is Agent.ADAM and name in lost)
            else End.RIGHT,
            seconds=600.0,
            cost_usd=0.03,
        )
        for index, name in enumerate(NAMES)
        for run in range(1, runs + 1)
        for agent in Agent
    }


def fail_by_place(records: Records, run_id: RunId) -> None:
    records[run_id] = Record(End.COMPUTER_FAILED, 0.0, 0.0)


class VerdictOnRecords(unittest.TestCase):
    def assert_verdict(self, report: Report, verdict: Verdict) -> None:
        self.assertIs(report.verdict, verdict, report.reason)

    def test_no_records_ask_for_the_first_two_runs_of_each_task(self) -> None:
        report = judge(plan_with(), {})
        self.assert_verdict(report, Verdict.CONTINUE)
        self.assertEqual(set(report.runs_to_do), set(records_up_to(2)))

    def test_an_equal_adam_passes_after_two_runs(self) -> None:
        report = judge(plan_with(), records_up_to(2))
        self.assert_verdict(report, Verdict.PASS)
        assert report.all_tasks is not None
        self.assertEqual(report.all_tasks.look, 1)

    def test_a_close_result_asks_for_the_next_two_runs_and_shows_no_numbers(
        self,
    ) -> None:
        report = judge(plan_with(), records_up_to(2, lost_by_adam=3))
        self.assert_verdict(report, Verdict.CONTINUE)
        self.assertEqual({run_id.run for run_id in report.runs_to_do}, {3, 4})
        self.assertIsNone(report.all_tasks)

    def test_a_close_result_fails_after_the_last_look(self) -> None:
        report = judge(plan_with(), records_up_to(8, lost_by_adam=3))
        self.assert_verdict(report, Verdict.FAIL)
        assert report.all_tasks is not None
        self.assertEqual(report.all_tasks.broken_rules, ["success"])

    def test_runs_after_the_deciding_look_change_nothing(self) -> None:
        records = records_up_to(2, lost_by_adam=9)
        self.assert_verdict(judge(plan_with(), records), Verdict.FAIL)
        later = {i: r for i, r in records_up_to(8).items() if i.run > 2}
        self.assert_verdict(judge(plan_with(), records | later), Verdict.FAIL)
        self.assert_verdict(judge(plan_with(), records_up_to(2) | later), Verdict.PASS)

    def test_a_failed_stability_test_fails_without_any_run(self) -> None:
        self.assert_verdict(judge(plan_with(stability_passed=False), {}), Verdict.FAIL)
        self.assert_verdict(judge(plan_with(), {}), Verdict.CONTINUE)


class FailuresOfThePlace(unittest.TestCase):
    def test_the_pair_is_done_again_by_both_agents(self) -> None:
        records = records_up_to(2)
        fail_by_place(records, RunId(NAMES[1], 2, 1, Agent.ADAM))
        report = judge(plan_with(), records)
        self.assertIs(report.verdict, Verdict.CONTINUE)
        again = [RunId(NAMES[1], 2, 2, agent) for agent in Agent]
        self.assertEqual(report.runs_to_do, again)
        for run_id in again:
            records[run_id] = Record(End.RIGHT, 600.0, 0.03)
        self.assertIs(judge(plan_with(), records).verdict, Verdict.PASS)

    def test_a_pair_that_counts_is_not_done_again(self) -> None:
        records = records_up_to(2)
        records[RunId(NAMES[0], 1, 2, Agent.ADAM)] = Record(End.RIGHT, 600.0, 0.03)
        with self.assertRaisesRegex(InputError, "without a failure of the place"):
            judge(plan_with(), records)

    def test_more_than_one_run_in_twenty_asks_for_all_runs_again(self) -> None:
        records = records_up_to(2)
        for run_id in sorted(records)[:12]:
            fail_by_place(records, run_id)
        self.assertIs(judge(plan_with(), records).verdict, Verdict.CONTINUE)
        fail_by_place(records, sorted(records)[12])
        self.assertIs(judge(plan_with(), records).verdict, Verdict.RERUN)


class BrokenTasks(unittest.TestCase):
    def test_a_pass_waits_for_the_check_of_tasks_that_always_end_alike(self) -> None:
        records = records_up_to(2)
        records[RunId(NAMES[1], 1, 1, Agent.ADAM)] = Record(End.WRONG, 600.0, 0.03)
        report = judge(plan_with({}), records)
        self.assertIs(report.verdict, Verdict.CONTINUE)
        self.assertEqual(report.tasks_to_check, [n for n in NAMES if n != NAMES[1]])
        self.assertIsNone(report.all_tasks)
        checks = dict.fromkeys(report.tasks_to_check, Check.SOUND)
        self.assertIs(judge(plan_with(checks), records).verdict, Verdict.PASS)

    def test_a_pass_has_to_hold_without_the_broken_tasks_too(self) -> None:
        records = records_up_to(8, lost_by_adam=2)
        self.assertIs(judge(plan_with(), records).verdict, Verdict.PASS)
        kept = {name for index, name in enumerate(NAMES) if index % 4}
        both_right = [
            name
            for name in sorted(kept)
            if records[RunId(name, 1, 1, Agent.ADAM)].end is End.RIGHT
        ][:20]
        checks = ALL_SOUND | dict.fromkeys(both_right, Check.BROKEN)
        report = judge(plan_with(checks), records)
        self.assertIs(report.verdict, Verdict.FAIL)
        assert report.without_broken_tasks is not None
        self.assertEqual(report.without_broken_tasks.measures.tasks, 40)
        self.assertIn("success", report.without_broken_tasks.broken_rules)


class Files(unittest.TestCase):
    LINE = (
        '{"task": "task-01", "agent": "adam", "run": 1, "try": 1, "end": "right",'
        ' "seconds": 1.5, "cost_usd": 0.2}'
    )

    def test_a_line_is_read_as_one_run(self) -> None:
        self.assertEqual(
            parse_records([self.LINE], plan_with()),
            {RunId("task-01", 1, 1, Agent.ADAM): Record(End.RIGHT, 1.5, 0.2)},
        )

    def test_a_line_that_breaks_the_format_is_refused(self) -> None:
        for old, new, reason in (
            ("task-01", "task-99", "not in the plan"),
            ('"adam"', '"codex"', "none of"),
            ('"run": 1', '"run": 0', "whole number"),
            ('"run": 1', '"run": true', "whole number"),
            ('"right"', '"fine"', "none of"),
            ("1.5", "NaN", "finite"),
            ("1.5", "0", "took no time"),
            ("0.2", "-1", "finite"),
            ("0.2", '"0.2"', "not a number"),
            ('"try"', '"retry"', "unknown fields"),
            ("{", "", "not JSON"),
        ):
            with self.subTest(new=new):
                self.assertIn(old, self.LINE)
                with self.assertRaisesRegex(InputError, reason):
                    parse_records([self.LINE.replace(old, new, 1)], plan_with())

    def test_a_run_with_two_records_is_refused(self) -> None:
        with self.assertRaisesRegex(
            InputError, "line 2: this run has a record already"
        ):
            parse_records([self.LINE, self.LINE], plan_with())

    def test_a_plan_with_too_few_sound_tasks_is_refused(self) -> None:
        tasks = dict(zip(NAMES, KINDS, strict=True))
        for broken, refused in ((20, False), (21, True)):
            checks = dict.fromkeys(NAMES[:broken], "broken")
            text = json.dumps(
                {
                    "attempt": 1,
                    "stability_passed": True,
                    "tasks": tasks,
                    "checks": checks,
                }
            )
            with self.subTest(broken=broken):
                if refused:
                    with self.assertRaisesRegex(InputError, "fewer than 40"):
                        parse_plan(text)
                else:
                    self.assertEqual(len(parse_plan(text).checks), broken)


class CommandLine(unittest.TestCase):
    def run_judge(self, records: str) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as folder:
            plan_file, records_file = (
                Path(folder, "plan.json"),
                Path(folder, "records.jsonl"),
            )
            plan = plan_with()
            plan_file.write_text(
                json.dumps(
                    {
                        "attempt": plan.attempt,
                        "stability_passed": plan.stability_passed,
                        "tasks": dict(plan.tasks),
                        "checks": dict(plan.checks),
                    }
                )
            )
            records_file.write_text(records)
            return subprocess.run(
                [sys.executable, "-m", "judge", str(plan_file), str(records_file)],
                cwd=Path(__file__).parent.parent,
                capture_output=True,
                text=True,
                check=False,
            )

    def test_the_verdict_is_printed_as_json(self) -> None:
        lines = [
            json.dumps(
                {
                    "task": i.task,
                    "agent": i.agent,
                    "run": i.run,
                    "try": i.try_number,
                    "end": record.end,
                    "seconds": record.seconds,
                    "cost_usd": record.cost_usd,
                }
            )
            for i, record in records_up_to(2).items()
        ]
        done = self.run_judge("\n".join(lines))
        self.assertEqual((done.returncode, done.stderr), (0, ""))
        self.assertEqual(json.loads(done.stdout)["verdict"], "pass")

    def test_a_broken_file_ends_with_an_error(self) -> None:
        done = self.run_judge("{}\n")
        self.assertEqual((done.returncode, done.stdout), (2, ""))
        self.assertIn("records line 1", done.stderr)


class Simulation(unittest.TestCase):
    def test_its_runs_written_as_records_get_the_same_verdict(self) -> None:
        design = DESIGNS["chosen"]
        seen = set()
        for number in range(12):
            world = WORLDS["same" if number % 2 else "10 worse"]
            verdict, runs = compare(random.Random(number), design, world, attempt=1)
            rng = random.Random(number)
            drawn = list(draw_tasks(rng, world, design.tasks))
            records: Records = {}
            done = 0
            for look in design.rule.looks:
                for name, (task, adam, claude) in zip(NAMES, drawn, strict=True):
                    for run in range(done + 1, look.runs + 1):
                        for agent, truth, sums in (
                            (Agent.ADAM, adam, task.adam),
                            (Agent.CLAUDE_CODE, claude, task.claude),
                        ):
                            right, cost = sums.right, sums.cost
                            truth.run(rng, sums)
                            records[RunId(name, run, 1, agent)] = Record(
                                End.RIGHT if sums.right > right else End.WRONG,
                                sums.seconds[-1],
                                sums.cost - cost,
                            )
                done = look.runs
            report = judge(plan_with(), records, RULE)
            assert report.all_tasks is not None
            self.assertIs(report.verdict, verdict)
            self.assertEqual(RULE.looks[report.all_tasks.look - 1].runs, runs)
            seen.add(verdict)
        self.assertEqual(seen, {Verdict.PASS, Verdict.FAIL}, f"seed {SEED}")


if __name__ == "__main__":
    unittest.main()
