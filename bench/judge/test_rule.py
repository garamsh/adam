import unittest
from collections.abc import Callable

from judge.rule import (
    RULE,
    AgentRuns,
    Kind,
    TaskRuns,
    Verdict,
    broken_rules,
    decide,
    measure,
    success_bound,
    t_quantile,
)
from judge.simulate import SHARE_OF_KINDS

KINDS = [kind for kind, share in SHARE_OF_KINDS.items() for _ in range(share)]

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


class EachPartOfTheRule(unittest.TestCase):
    def test_nothing_is_broken_by_an_equal_adam(self) -> None:
        self.assertEqual(broken(8, lambda _index, _task: None), [])

    def test_the_bound_of_the_success_is_the_mean_less_t_errors(self) -> None:
        measures = measure(tasks_after(8, lose(6, 8)), 8)
        self.assertAlmostEqual(measures.success, -0.1)
        self.assertAlmostEqual(measures.success_error, (0.09 / 59) ** 0.5)
        self.assertAlmostEqual(
            success_bound(measures, RULE, 1),
            -0.1 - 2.4345 * (0.09 / 59) ** 0.5,
            places=4,
        )

    def test_success_breaks_when_the_bound_reaches_ten_points(self) -> None:
        self.assertEqual(broken(8, lose(1, 8)), [])
        self.assertEqual(broken(8, lose(3, 8)), ["success"])

    def test_a_later_attempt_asks_more(self) -> None:
        self.assertEqual(broken(8, lose(2, 8), attempt=1), [])
        self.assertEqual(broken(8, lose(2, 8), attempt=4), ["success"])

    def test_a_kind_may_be_thirty_points_behind_and_not_more(self) -> None:
        def behind(runs_lost: int) -> Change:
            long_tasks = [
                i for i, kind in enumerate(KINDS) if kind is Kind.LONG and i % 4
            ]

            def change(index: int, task: TaskRuns) -> None:
                if index in long_tasks:
                    task.adam.right -= runs_lost

            return change

        # Claude Code does four of the five long tasks: 3 of 8 runs each are 30 points.
        self.assertEqual(broken(8, behind(3)), [])
        self.assertEqual(broken(8, behind(4)), ["kinds"])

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

    def test_time_may_be_half_as_long_again_and_not_more(self) -> None:
        def slower(factor: float) -> Change:
            def change(_index: int, task: TaskRuns) -> None:
                task.adam.seconds[:] = [
                    factor * seconds for seconds in task.adam.seconds
                ]

            return change

        self.assertEqual(broken(8, slower(1.5)), [])
        self.assertEqual(broken(8, slower(1.51)), ["time"])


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

    def test_tasks_too_easy_for_claude_code_are_no_measure(self) -> None:
        def easy(_index: int, task: TaskRuns) -> None:
            task.adam.right = task.claude.right = 2

        self.assertIs(decide(tasks_after(2, easy), RULE, RULE.looks[0]), Verdict.RERUN)


if __name__ == "__main__":
    unittest.main()
