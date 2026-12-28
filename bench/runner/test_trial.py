"""Tests of how a run ends."""

import unittest

from judge.records import End
from runner.gate import RunGate
from runner.ledger import RunName
from runner.prices import Usd
from runner.trial import AgentEnd, Finished, end_of


def seen(**of_the_gate: object) -> RunGate:
    gate = RunGate(RunName("a"), Usd(1), answered=1)
    for name, value in of_the_gate.items():
        setattr(gate, name, value)
    return gate


def ended(
    agent: AgentEnd = AgentEnd.DONE,
    reward: float | None = 1,
    *,
    calls: int = 3,
    **of_the_gate: object,
) -> End:
    return end_of(Finished(agent, 10, reward), seen(**of_the_gate), calls=calls)


def silent(agent: AgentEnd, reward: float | None, calls: int) -> End:
    """How a run ends that the model never answered."""
    gate = seen(answered=0, errors=1, provider_failed=True)
    return end_of(Finished(agent, 10, reward), gate, calls=calls)


class EndTest(unittest.TestCase):
    def test_the_test_of_the_task_decides(self) -> None:
        self.assertIs(ended(), End.RIGHT)
        self.assertIs(ended(reward=0), End.WRONG)
        self.assertIs(ended(reward=None), End.TESTS_NOT_RUN)

    def test_a_limit_fails_the_agent_whatever_the_test_says(self) -> None:
        self.assertIs(ended(refused_for_cost=True), End.COST_LIMIT)
        self.assertIs(ended(AgentEnd.TIMED_OUT), End.TIME_LIMIT)

    def test_a_run_the_model_never_answered_is_of_the_place(self) -> None:
        for agent in AgentEnd:
            for reward in (None, 0, 1):
                with self.subTest(agent=agent, reward=reward):
                    self.assertIs(silent(agent, reward, 0), End.COMPUTER_FAILED)
                    # A call that may have been billed is no answer either.
                    self.assertIs(silent(agent, reward, 1), End.COMPUTER_FAILED)

    def test_a_run_that_ended_on_the_providers_errors_is_not_the_agents(self) -> None:
        for agent in AgentEnd:
            for reward in (None, 0):
                with self.subTest(agent=agent, reward=reward):
                    end = ended(agent, reward, provider_failed=True)
                    self.assertIs(end, End.MODEL_API_DOWN)

    def test_a_run_never_answered_for_its_own_requests_is_the_agents(self) -> None:
        cases = {
            AgentEnd.DONE: End.WRONG,
            AgentEnd.FAILED: End.CRASH,
            AgentEnd.TIMED_OUT: End.TIME_LIMIT,
        }
        for agent, expected in cases.items():
            with self.subTest(agent=agent):
                end = ended(agent, 0, answered=0, errors=1, calls=0)
                self.assertIs(end, expected)

    def test_work_that_is_right_stays_right_after_the_providers_errors(self) -> None:
        self.assertIs(ended(provider_failed=True), End.RIGHT)

    def test_the_cost_limit_is_apart_from_the_providers_errors(self) -> None:
        self.assertIs(
            ended(reward=0, refused_for_cost=True, provider_failed=True), End.COST_LIMIT
        )

    def test_a_run_that_the_budget_cut_is_not_at_its_cost_limit(self) -> None:
        for agent in AgentEnd:
            for calls in (0, 3):
                with self.subTest(agent=agent, calls=calls):
                    end = ended(agent, 0, refused_for_budget=True, calls=calls)
                    self.assertIs(end, End.COMPUTER_FAILED)
        self.assertIs(ended(refused_for_budget=True), End.RIGHT)

    def test_a_run_without_a_call_is_not_right(self) -> None:
        self.assertIs(ended(calls=0), End.WRONG)


if __name__ == "__main__":
    unittest.main()
