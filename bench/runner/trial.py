"""One run as the runner sees it: what is asked for, and what came of it.

What stands behind `Trial` gives a computer and an agent. It is changed without a
change here.
"""

from collections.abc import Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Protocol

from judge.records import End, RunId
from runner import RunnerError
from runner.gate import RunGate, Token

# Seconds from the mark of a resumed task to the kill, the same for both agents. An
# agent writes its session down a moment after it acts: Claude Code, killed within
# 0.05 s of its command's start, had written no conversation to go on with.
KILL_AFTER_MARK = 2.0
# In the metadata of a run: since when its agent, done, waited for what it left open.
WAITED_FROM = "waited_from"


class AgentEnd(StrEnum):
    DONE = "done"
    TIMED_OUT = "timed-out"
    FAILED = "failed"


class ComputerFailed(RunnerError):
    """The computer of a run did not start, or was lost."""


@dataclass(frozen=True)
class Job:
    run_id: RunId
    folder: Path
    time_limit: float
    version: str
    model: str
    # Where the agent reaches the model: see Gate.
    token: Token


@dataclass(frozen=True)
class Finished:
    agent: AgentEnd
    # From the instruction to the agent's last answer.
    seconds: float
    # What the task's test gave, 1 or 0; None when the test could not be run.
    reward: float | None
    explain: Mapping[str, object] = field(default_factory=dict)


class Trial(Protocol):
    def run(self, job: Job) -> Finished:
        """Runs one agent on one task. Raises ComputerFailed."""
        ...

    def can_regrade(self, job: Job) -> bool:
        """Says if what the run left can be graded without the agent."""
        ...

    def regrade(self, job: Job) -> float | None:
        """Grades what a run left once more; None when the test could not be run."""
        ...

    def stop(self) -> None:
        """Ends the runs that are going on, from another thread."""
        ...


def end_of(finished: Finished, seen: RunGate, *, calls: int) -> End:
    """How a run ended, from what the trial and the gate saw.

    A limit and a crash are the agent's failure whatever the test says, but not when
    the last error since the last answer was of the provider's side: a run the model
    never answered is then a failure of the computer, and any other of the model's API
    unless the agent did the task all the same. A run that the budget of all runs cut
    is likewise a failure of the computer, unless its task was done.
    """
    if seen.never_answered and seen.provider_failed:
        return End.COMPUTER_FAILED
    if seen.refused_for_cost and calls:
        return End.COST_LIMIT
    done = finished.agent is AgentEnd.DONE and finished.reward == 1
    if (seen.refused_for_budget or seen.provider_failed) and not done:
        return End.COMPUTER_FAILED if seen.refused_for_budget else End.MODEL_API_DOWN
    if finished.agent is not AgentEnd.DONE:
        timed_out = finished.agent is AgentEnd.TIMED_OUT
        return End.TIME_LIMIT if timed_out else End.CRASH
    if finished.reward is None:
        return End.TESTS_NOT_RUN
    # A run that never reached the model did not do the task.
    return End.RIGHT if finished.reward == 1 and calls else End.WRONG
