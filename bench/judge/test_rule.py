import unittest
from collections.abc import Callable
from dataclasses import replace
from math import log

from judge.rule import (
    RULE,
    TASKS_OF_KIND,
    AgentRuns,
    Kind,
    Look,
    Measures,
    TaskRuns,
    Verdict,
    broken_rules,
    decide,
    fails_before_long,
    hopeless,
    measure,
    success_score,
    success_score_needed,
    t_quantile,
)

KINDS = [kind for kind, share in TASKS_OF_KIND.items() for _ in range(share)]

type Change = Callable[[int, TaskRuns], None]


def tasks_after(
    runs: int, change: Change = lambda _index, _task: None
) -> list[TaskRuns]:
    """Both agents do three tasks in four alike; then the change is made."""
    tasks = []
    for index, kind in enumerate(KINDS):
        right = 0 if index % 4 == 0 else runs
        task = TaskRuns(
            kind,
            AgentRuns(right, 1.0 * runs, [600.0] * runs),
            AgentRuns(right, 1.0 * runs, [600.0] * runs),
        )
        change(index, task)
        tasks.append(task)
    return tasks


def broken(runs: int, change: Change, attempt: int = 1) -> list[str]:
    return broken_rules(measure(tasks_after(runs, change), runs), RULE, attempt)


def lose(count: int, runs: int) -> Change:
    """Adam fails every run of this many tasks that Claude Code does."""
    lost = [index for index in range(len(KINDS)) if index % 4][::3][:count]

    def change(index: int, task: TaskRuns) -> None:
        if index in lost:
            task.adam.right -= runs

    return change


class TQuantile(unittest.TestCase):
    def test_agrees_with_published_tables(self) -> None:
        for probability, degrees, expected in (
            (0.975, 60, 2.000),
            (0.99, 60, 2.390),
            (0.999, 60, 3.232),
            (0.975, 40, 2.021),
            (0.999, 40, 3.307),
            (0.99, 120, 2.358),
        ):
            with self.subTest(probability=probability, degrees=degrees):
                self.assertAlmostEqual(
                    t_quantile(probability, degrees), expected, places=3
                )


def measures_with(**changes: object) -> Measures:
    """An equal Adam after eight runs of sixty tasks, but for the changes."""
    equal = Measures(
        tasks=60,
        success=0.0,
        success_error=0.02,
        success_skew=0.0,
        percent_behind=dict.fromkeys(Kind, 0.0),
        percent_limited=dict.fromkeys(Kind, 0.0),
        log_cost=0.0,
        log_cost_error=0.02,
        cost_for_each_done=1.0,
        time=1.0,
        adam_seconds=600.0,
        claude_seconds=600.0,
    )
    return replace(equal, **changes)  # type: ignore[arg-type]


class EachNumberOfTheRule(unittest.TestCase):
    """Each number of comparison.md, right inside and right outside."""

    def assert_edge(
        self, name: str, inside: Measures, outside: Measures, attempt: int = 1
    ) -> None:
        self.assertEqual(broken_rules(inside, RULE, attempt), [])
        self.assertEqual(broken_rules(outside, RULE, attempt), [name])

    def test_success_needs_the_stated_errors_at_each_attempt(self) -> None:
        # Student's t with 59 degrees at 99.25%, 99.625% and 99.8125%.
        for attempt, needed in ((1, 2.5057), (2, 2.7692), (3, 3.0183)):
            with self.subTest(attempt=attempt):
                self.assert_edge(
                    "success",
                    measures_with(success=-0.1 + 0.02 * (needed + 0.003)),
                    measures_with(success=-0.1 + 0.02 * (needed - 0.003)),
                    attempt,
                )

    def test_the_bound_of_the_cost_is_at_one_point_two(self) -> None:
        # Student's t with 59 degrees at 99.7%, 99.85% and 99.925%.
        for attempt, needed in ((1, 2.8508), (2, 3.0959), (3, 3.3303)):
            error = 0.04
            with self.subTest(attempt=attempt):
                self.assert_edge(
                    "bound of the cost",
                    measures_with(
                        log_cost=log(1.2) - error * (needed + 0.003),
                        log_cost_error=error,
                    ),
                    measures_with(
                        log_cost=log(1.2) - error * (needed - 0.003),
                        log_cost_error=error,
                    ),
                    attempt,
                )

    def test_a_kind_may_be_thirty_points_behind(self) -> None:
        for kind in Kind:
            with self.subTest(kind=kind):
                self.assert_edge(
                    "kinds",
                    measures_with(percent_behind={**dict.fromkeys(Kind, 0), kind: 30}),
                    measures_with(
                        percent_behind={**dict.fromkeys(Kind, 0), kind: 30.1}
                    ),
                )

    def test_fewer_than_half_the_runs_of_a_kind_may_meet_a_limit(self) -> None:
        self.assert_edge(
            "limits",
            measures_with(percent_limited={Kind.MEND: 0, Kind.LONG: 49.9}),
            measures_with(percent_limited={Kind.MEND: 0, Kind.LONG: 50.0}),
        )

    def test_both_costs_may_be_a_tenth_higher(self) -> None:
        self.assert_edge(
            "cost over all tasks",
            measures_with(log_cost=log(1.0999)),
            measures_with(log_cost=log(1.1001)),
        )
        self.assert_edge(
            "cost for each task done",
            measures_with(cost_for_each_done=1.10),
            measures_with(cost_for_each_done=1.101),
        )

    def test_each_look_stops_a_hopeless_comparison_at_its_own_line(self) -> None:
        for look, success_line, cost_line in (
            (RULE.before_long, 0.0, 1.0),
            (RULE.looks[0], 0.0, 2.0),
            (RULE.looks[1], 0.7, 1.6),
            (RULE.looks[2], 1.4, 1.3),
        ):
            for step, stopped in ((0.01, False), (-0.01, True)):
                assert look is not None
                with self.subTest(look=look, stopped=stopped):
                    success = measures_with(success=-0.1 + 0.02 * (success_line + step))
                    self.assertIs(hopeless(success, RULE, look), stopped)
                    cost = measures_with(log_cost=log(1.1) + 0.02 * (cost_line - step))
                    self.assertIs(hopeless(cost, RULE, look), stopped)

    def test_the_looks_are_after_two_four_six_and_eight_runs(self) -> None:
        self.assertEqual([look.runs for look in RULE.looks], [2, 4, 6, 8])

    def test_the_check_before_long_work_is_within_the_first_look(self) -> None:
        self.assertEqual(RULE.before_long, Look(2, 0.0, 1.0))


def without_long_work(change: Change) -> list[TaskRuns]:
    """The first block with no run of long work yet."""
    return [
        TaskRuns(task.kind) if task.kind is Kind.LONG else task
        for task in tasks_after(2, change)
    ]


class BeforeLongWork(unittest.TestCase):
    def test_an_equal_adam_goes_on(self) -> None:
        tasks = without_long_work(lambda _index, _task: None)
        self.assertFalse(fails_before_long(tasks, RULE))

    def test_an_adam_far_behind_stops(self) -> None:
        def behind(index: int, task: TaskRuns) -> None:
            if index % 4 and index % 3 == 0:
                task.adam.right = 0

        self.assertTrue(fails_before_long(without_long_work(behind), RULE))

    def test_a_dear_adam_stops(self) -> None:
        for factor, stops in ((1.05, False), (1.2, True)):

            def dearer(_index: int, task: TaskRuns, by: float = factor) -> None:
                task.adam.cost *= by

            with self.subTest(factor=factor):
                tasks = without_long_work(dearer)
                self.assertIs(fails_before_long(tasks, RULE), stops)

    def test_tasks_too_hard_to_tell_are_left_to_the_first_look(self) -> None:
        def nothing_right(_index: int, task: TaskRuns) -> None:
            task.adam.right = task.claude.right = 0
            task.adam.cost *= 2

        self.assertFalse(fails_before_long(without_long_work(nothing_right), RULE))

    def test_a_rule_without_the_check_stops_nothing(self) -> None:
        def dearer(_index: int, task: TaskRuns) -> None:
            task.adam.cost *= 2

        rule = replace(RULE, before_long=None)
        self.assertFalse(fails_before_long(without_long_work(dearer), rule))


class SkewOfTheSuccess(unittest.TestCase):
    def test_a_lean_to_one_side_lowers_the_score_by_halls_formula(self) -> None:
        measures = measures_with(success=-0.04, success_skew=-2.0)
        # t = 3: 3 - 2 * 19 / (6 * 60**0.5) + 4 * 27 / (27 * 60)
        self.assertAlmostEqual(success_score(measures, RULE), 2.24900, places=4)

    def test_a_lean_to_the_other_side_changes_nothing(self) -> None:
        measures = measures_with(success=-0.04, success_skew=2.0)
        self.assertAlmostEqual(success_score(measures, RULE), 3.0)

    def test_the_skew_is_that_of_the_differences(self) -> None:
        measures = measure(tasks_after(8, lose(6, 8)), 8)
        # Six of sixty differences are -1 and the rest 0.
        third_moment = (6 * -(0.9**3) + 54 * 0.1**3) / 60
        self.assertAlmostEqual(measures.success_skew, third_moment / (5.4 / 59) ** 1.5)

    def test_a_better_adam_never_scores_less(self) -> None:
        for skew in (-8.0, -3.0, -1.0, 0.0):
            scores = [
                success_score(
                    measures_with(success=-0.1 + step / 200, success_skew=skew), RULE
                )
                for step in range(40)
            ]
            with self.subTest(skew=skew):
                self.assertEqual(scores, sorted(scores))

    def test_tasks_lost_whole_do_not_pass_where_students_t_would(self) -> None:
        measures = measure(tasks_after(8, lose(2, 8)), 8)
        uncorrected = (measures.success + 0.1) / measures.success_error
        self.assertGreater(uncorrected, success_score_needed(measures, RULE, 1))
        self.assertEqual(broken_rules(measures, RULE, 1), ["success"])


class EachPartOfTheRule(unittest.TestCase):
    def test_nothing_is_broken_by_an_equal_adam(self) -> None:
        self.assertEqual(broken(8, lambda _index, _task: None), [])

    def test_success_is_the_mean_over_tasks_with_its_error(self) -> None:
        measures = measure(tasks_after(8, lose(6, 8)), 8)
        self.assertAlmostEqual(measures.success, -0.1)
        self.assertAlmostEqual(measures.success_error, (0.09 / 59) ** 0.5)

    def test_runs_at_a_limit_are_counted_over_both_agents(self) -> None:
        def limited(index: int, task: TaskRuns) -> None:
            if task.kind is Kind.LONG:
                task.adam.limited = 8
                task.claude.limited = 4 if index % 2 else 0

        measures = measure(tasks_after(8, limited), 8)
        claude = 4 * sum(
            index % 2 for index, kind in enumerate(KINDS) if kind is Kind.LONG
        )
        self.assertAlmostEqual(
            measures.percent_limited[Kind.LONG], 100 * (40 + claude) / 80
        )
        self.assertEqual(measures.percent_limited[Kind.MEND], 0)

    def test_a_kind_is_behind_by_the_runs_that_only_claude_code_did(self) -> None:
        def behind(index: int, task: TaskRuns) -> None:
            if task.kind is Kind.LONG and index % 4:
                task.adam.right -= 3

        # Claude Code does four of the five long tasks: 3 of 8 runs each are 30 points.
        measures = measure(tasks_after(8, behind), 8)
        self.assertEqual(measures.percent_behind[Kind.LONG], 30)
        self.assertEqual(measures.percent_behind[Kind.MEND], 0)

    def test_the_cost_over_all_tasks_counts_each_task_alike(self) -> None:
        def dearer(factor: float) -> Change:
            def change(index: int, task: TaskRuns) -> None:
                if index:
                    task.adam.cost *= factor
                else:
                    task.adam.cost *= 100
                    task.claude.cost *= 100

            return change

        self.assertEqual(broken(8, dearer(1.10)), [])
        self.assertEqual(broken(8, dearer(1.13)), ["cost over all tasks"])

    def test_the_bound_of_the_cost_breaks_when_the_ratios_lie_far_apart(self) -> None:
        def apart(index: int, task: TaskRuns) -> None:
            task.adam.cost *= 1.9 if index % 2 else 1 / 1.9

        found = broken(8, apart)
        self.assertIn("bound of the cost", found)
        self.assertNotIn("cost over all tasks", found)

    def test_one_dear_task_breaks_the_cost_for_each_task_done_only(self) -> None:
        def one_dear(index: int, task: TaskRuns) -> None:
            if index == 1:
                task.adam.cost *= 10

        self.assertEqual(broken(8, one_dear), ["cost for each task done"])

    def test_an_adam_that_did_no_task_has_no_cost_for_each_done(self) -> None:
        def nothing_right(_index: int, task: TaskRuns) -> None:
            task.adam.right = 0

        self.assertIsNone(measure(tasks_after(8, nothing_right), 8).cost_for_each_done)
        self.assertIn("cost for each task done", broken(8, nothing_right))

    def test_a_ratio_is_cut_at_a_quarter_and_at_four(self) -> None:
        def extremes(index: int, task: TaskRuns) -> None:
            if index < 2:
                task.adam.cost *= 1000 if index else 0.001

        self.assertAlmostEqual(measure(tasks_after(8, extremes), 8).cost, 1.0)

    def test_an_agent_that_spent_nothing_on_a_task_makes_its_ratio_one(self) -> None:
        def nothing(index: int, task: TaskRuns) -> None:
            if index == 0:
                task.adam.cost = 0.0

        self.assertAlmostEqual(measure(tasks_after(8, nothing), 8).cost, 1.0)

    def test_time_is_reported_and_breaks_no_rule(self) -> None:
        def slower(_index: int, task: TaskRuns) -> None:
            task.claude.seconds[:] = [100.0] * len(task.claude.seconds)
            task.adam.seconds[:] = [900.0] * len(task.adam.seconds)

        measures = measure(tasks_after(8, slower), 8)

        self.assertEqual(
            (measures.adam_seconds, measures.claude_seconds, measures.time),
            (900.0, 100.0, 9.0),
        )
        self.assertEqual(broken_rules(measures, RULE, 1), [])


class DecisionAtALook(unittest.TestCase):
    def test_an_equal_adam_passes_at_the_first_look(self) -> None:
        self.assertIs(decide(tasks_after(2), RULE, RULE.looks[0]), Verdict.PASS)

    def test_a_close_result_goes_on_until_the_last_look_and_fails_there(self) -> None:
        verdicts = [
            decide(tasks_after(look.runs, lose(3, look.runs)), RULE, look)
            for look in RULE.looks
        ]
        self.assertEqual(verdicts, [Verdict.CONTINUE] * 3 + [Verdict.FAIL])

    def test_a_much_worse_adam_fails_at_the_first_look(self) -> None:
        self.assertIs(
            decide(tasks_after(2, lose(9, 2)), RULE, RULE.looks[0]), Verdict.FAIL
        )

    def test_a_much_dearer_adam_fails_at_the_first_look(self) -> None:
        def dearer(index: int, task: TaskRuns) -> None:
            task.adam.cost *= 1.4 if index % 2 else 1.6

        self.assertIs(decide(tasks_after(2, dearer), RULE, RULE.looks[0]), Verdict.FAIL)

    def test_claude_code_has_to_do_between_half_and_nine_tenths(self) -> None:
        def right_runs(count: int) -> Change:
            def change(index: int, task: TaskRuns) -> None:
                right = min(2, max(0, count - 2 * index))
                task.adam.right = task.claude.right = right

            return change

        for count, verdict in (
            (59, Verdict.RERUN_TASKS),
            (60, Verdict.PASS),
            (108, Verdict.PASS),
            (109, Verdict.RERUN_TASKS),
        ):
            with self.subTest(right_of_120=count):
                tasks = tasks_after(2, right_runs(count))
                self.assertEqual(sum(t.claude.right for t in tasks), count)
                self.assertIs(decide(tasks, RULE, RULE.looks[0]), verdict)

    def test_only_the_first_look_judges_the_tasks(self) -> None:
        def easy(_index: int, task: TaskRuns) -> None:
            task.adam.right = task.claude.right = 4

        self.assertIs(decide(tasks_after(4, easy), RULE, RULE.looks[1]), Verdict.PASS)


if __name__ == "__main__":
    unittest.main()
