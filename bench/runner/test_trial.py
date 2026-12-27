"""Tests of how a run ends."""

import unittest

from judge.records import End
from runner.trial import AgentEnd, Finished, end_of


def ended(
    agent: AgentEnd = AgentEnd.DONE,
    reward: float | None = 1,
    *,
    refused: bool = False,
    unanswered: int = 0,
    calls: int = 3,
) -> End:
    finished = Finished(agent, 10, reward)
    return end_of(
        finished, refused_for_cost=refused, unanswered=unanswered, calls=calls
    )


class EndTest(unittest.TestCase):
    def test_the_test_of_the_task_decides(self) -> None:
        self.assertIs(ended(), End.RIGHT)
        self.assertIs(ended(reward=0), End.WRONG)
        self.assertIs(ended(reward=None), End.TESTS_NOT_RUN)

    def test_a_limit_fails_the_agent_whatever_the_test_says(self) -> None:
        self.assertIs(ended(refused=True), End.COST_LIMIT)
        self.assertIs(ended(AgentEnd.TIMED_OUT), End.TIME_LIMIT)

    def test_a_failure_with_unanswered_calls_is_of_the_model_api(self) -> None:
        self.assertIs(ended(AgentEnd.FAILED), End.CRASH)
        self.assertIs(ended(AgentEnd.FAILED, unanswered=2), End.MODEL_API_DOWN)

    def test_a_run_the_model_api_never_answered_is_of_the_place(self) -> None:
        for agent in AgentEnd:
            with self.subTest(agent=agent):
                end = ended(agent, 0, unanswered=1, calls=0)
                self.assertIs(end, End.MODEL_API_DOWN)

    def test_a_run_without_a_call_is_not_right(self) -> None:
        self.assertIs(ended(calls=0), End.WRONG)


if __name__ == "__main__":
    unittest.main()
